//! Windows platform layer for the native SmoothScroll rewrite.
//!
//! Everything Win32 lives here so `smoothscroll-core` stays portable and the
//! UI/runtime in `smoothscroll-app` can be written against plain Rust types.
//!
//! See `docs/NATIVE_REWRITE.md` (§1–§2) for the contract. The public items below
//! are the agreed API between the platform and app crates; the implementation
//! lives in submodules (`hooks`, `tray`, `hotkey`, `pacer`, `apps`, `input`,
//! `system`, `util`).
//!
//! Threading model:
//! * `hooks::spawn_mouse_hook` runs a dedicated thread that installs `WH_MOUSE_LL`,
//!   owns a hidden Raw Input sink window and pumps messages. The user callback
//!   runs on that thread and must return quickly; returning `true` swallows the
//!   wheel event. Keep `SendInput` (i.e. [`emit_wheel`]) out of the hook
//!   callback: queue engine output and emit it from the pacer/app thread.
//! * `tray::spawn_tray_with_cookie_and_instance`, `hotkey::spawn_hotkey` and `pacer::spawn_pacer` each
//!   run their own thread; `stop()`/drop signals the host's stop event (and wakes
//!   its message loop) and joins. The tray/hotkey/hook threads never exit on a
//!   queued `WM_QUIT` (window- or thread-targeted, possibly forged): only their
//!   own stop event ends the loop.
//! * The global hotkey is registered **window-scoped** on a hidden message-only
//!   control window with a random per-launch class/id; a `WM_HOTKEY` is accepted
//!   only when its id, virtual key and modifier bits all match the live
//!   registration *and* the chord is physically held at handling time
//!   (registered modifiers down, or the bare F-key down), so forged posts that
//!   brute-force the 16-bit id are rejected; thread-queue `WM_HOTKEY` messages
//!   are ignored.
//! * `MouseHook`, `TrayIcon`, `HotkeyService`, `Pacer` and `SingleInstance` are
//!   `Drop`-safe: forgetting to call `stop()` still unhooks/removes the tray
//!   icon/unregisters the hotkey/joins the thread/close the mutex. The lock
//!   guards [`NamedMutex`] and [`FileLock`] are `Drop`-safe too; a
//!   [`NamedMutex`] must be dropped on the thread that acquired it.
//! * Tray/hotkey threads call [`signal_main_wake`] after enqueueing their
//!   channel events so the runtime can block on a [`WakeEvent`] instead of
//!   polling; see [`set_main_wake`].

// The crate is cfg-free at the root: pure helper modules are always compiled so
// `cargo test -p smoothscroll-platform --lib` runs on a Linux host as well as on
// Windows, while Win32-specific modules/items are gated with `#[cfg(windows)]`.
// On the host build only the pure helpers are unused outside tests.
#![cfg_attr(not(windows), allow(dead_code))]

// Always-compiled pure helpers (no Win32 dependency).
mod classify;
mod device_key;
mod shell_scroll;
mod text;

#[cfg(windows)]
mod apps;
#[cfg(windows)]
mod hooks;
#[cfg(windows)]
mod hotkey;
#[cfg(windows)]
mod input;
#[cfg(windows)]
mod pacer;
#[cfg(windows)]
mod system;
#[cfg(windows)]
mod tray;
#[cfg(windows)]
mod util;
#[cfg(windows)]
mod wake;

#[cfg(windows)]
pub use pacer::PacerWake;
pub use shell_scroll::{is_shell_scroll_process, ShellScroll};
#[cfg(windows)]
pub use wake::{open_wake, set_main_wake, signal_main_wake, WakeEvent, WakeOpen};

use smoothscroll_core::routing::{Axis, Modifiers};
use std::sync::Arc;
#[cfg(windows)]
use std::{
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicI32},
        mpsc::Receiver,
        Mutex,
    },
    thread::JoinHandle,
};

/// ExtraInfo marker written into our own injected wheel events so the low-level
/// hook can ignore them.
pub const WHEEL_MARKER: usize = 0x534D_4F4F; // "SMOO"

/// [`emit_wheel_neutralized`] mask bit: temporarily release Ctrl while emitting.
pub const NEUTRALIZE_CTRL: u32 = 1;
/// [`emit_wheel_neutralized`] mask bit: temporarily release Alt while emitting.
pub const NEUTRALIZE_ALT: u32 = 2;
/// [`emit_wheel_neutralized`] mask bit: temporarily release Shift while emitting.
pub const NEUTRALIZE_SHIFT: u32 = 4;

/// Default tray host window class. Per-config-dir instance trays use
/// `SmoothScrollTrayHostNative_<instance>` (see
/// [`spawn_tray_with_cookie_and_instance`]).
pub const TRAY_WINDOW_CLASS: &str = "SmoothScrollTrayHostNative";
/// Hidden hook-host window class (`WH_MOUSE_LL` + Raw Input sink). The runtime
/// creates it before the tray icon and it survives a tray-creation failure, so
/// tooling (e.g. the platform probe's full-probe guard) can use it to detect a
/// live runtime whose tray is absent. Forged lifecycle messages posted to it
/// are ignored; the hook thread stops only via its stop event.
pub const HOOK_WINDOW_CLASS: &str = "SmoothScrollHookHostNative";
/// Posted to the tray host to ask it to show settings. `wParam` must equal the
/// cookie the tray was spawned with (`spawn_tray_with_cookie_and_instance`);
/// a mismatched cookie is ignored by the host.
pub const TRAY_SHOW_SETTINGS_MESSAGE: u32 = 0x8000 + 0x51; // WM_APP + 0x51
/// Posted to the tray host to ask the runtime to quit (used by the on-demand
/// UI child process's "Quit SmoothScroll" action). `wParam` must equal the tray
/// host cookie; a mismatched cookie is ignored by the host.
pub const TRAY_QUIT_MESSAGE: u32 = 0x8000 + 0x54; // WM_APP + 0x54 (0x52 is tooltip, 0x53 tray callback)

#[derive(Clone, Debug, PartialEq)]
pub struct MonitorInfo {
    /// `\\.\DISPLAY1`
    pub device_name: String,
    /// Human friendly name (friendly device description or "Display N").
    pub friendly_name: String,
    pub x: i32,
    pub y: i32,
    pub width_px: i32,
    pub height_px: i32,
    pub work_x: i32,
    pub work_y: i32,
    pub work_width_px: i32,
    pub work_height_px: i32,
    pub is_primary: bool,
    pub refresh_hz: u32,
    pub dpi: u32,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct AppTarget {
    /// Resolved target window: root window under the cursor, except for UWP
    /// frame hosts where this is the hosted `Windows.UI.Core.CoreWindow`.
    pub hwnd: isize,
    pub pid: u32,
    /// Lowercase executable name including `.exe`, e.g. `chrome.exe`.
    pub process_name: String,
    pub display_name: String,
    pub title: String,
    pub exe_path: Option<String>,
    pub monitor_device: String,
    pub monitor_friendly: String,
    pub monitor_height_px: f64,
    pub is_elevated: bool,
    /// Built-in Windows/UWP app that already has native smooth scrolling.
    pub is_windows_app: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RunningApp {
    pub pid: u32,
    /// Lowercase executable name including `.exe`.
    pub process_name: String,
    pub display_name: String,
    pub exe_path: String,
    pub title: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct InputDevice {
    /// e.g. `vid_046d&pid_c52b`
    pub id: String,
    pub name: String,
    pub transport: String,
}

#[derive(Clone, Debug)]
pub struct RawWheelEvent {
    pub axis: Axis,
    pub delta: i32,
    pub x: i32,
    pub y: i32,
    /// Monotonic milliseconds (GetTickCount64).
    pub time_ms: u64,
    pub modifiers: Modifiers,
    pub injected: bool,
    pub extra_info: usize,
    /// Window/app under the cursor at event time. `None` for our own
    /// `WHEEL_MARKER` injected frames (the hook fast path skips target
    /// resolution for them) and for foreign injected non-marker events (the
    /// runtime discards those unless `--allow-injected` is on, in which case it
    /// resolves the cursor target itself). Shared from the hook thread's cached
    /// target so a physical wheel event does not clone the target's strings;
    /// hook targets are slim (`display_name`/`exe_path` empty, `title` empty
    /// for non-frame roots, `monitor_friendly` a fallback "Display N"); consumers
    /// that need owned metadata clone what they keep.
    pub target: Option<Arc<AppTarget>>,
    /// Raw Input device key for the device that last generated input.
    /// `None` for our own `WHEEL_MARKER` injected frames. Shared from the
    /// thread-local last-device state (no per-event allocation).
    pub device_key: Option<Arc<str>>,
    /// True when that device is a precision touchpad / digitizer. `false` for
    /// our own `WHEEL_MARKER` injected frames.
    pub touchpad_device: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum TrayEvent {
    LeftClick,
    LeftDoubleClick,
    RightClick {
        x: i32,
        y: i32,
    },
    /// Another instance asked us to show the settings window.
    OpenSettings,
    /// The on-demand UI asked the runtime to quit (tray panel "Quit").
    Quit,
    /// Display mode / resolution / DPI / monitor topology changed
    /// (`WM_DISPLAYCHANGE` on the tray host).
    DisplayChanged,
    /// The Windows session was unlocked (`WM_WTSSESSION_CHANGE` with
    /// `WTS_SESSION_UNLOCK`; requires the best-effort WTS registration done by
    /// the tray host).
    SessionUnlocked,
    /// The system resumed from sleep/hibernate (`WM_POWERBROADCAST` with
    /// `PBT_APMRESUMEAUTOMATIC` or `PBT_APMRESUMESUSPEND`).
    SystemResume,
    /// The tray host lost its icon or its thread is exiting: the shell's
    /// `TaskbarCreated` re-add failed (both `NIM_ADD` and `NIM_MODIFY`), the
    /// message loop ended unexpectedly (`GetMessageW` error), or the host
    /// thread panicked outside the wndproc guard. The runtime should drop this
    /// tray host (stopping/joining it) and spawn a fresh one; the normal retry
    /// cooldown applies if the respawn also fails.
    TrayLost,
}

// ---------------------------------------------------------------------------
// Tray broadcast coalescing (pure; compiled and tested on the host as well)
// ---------------------------------------------------------------------------

/// Minimum spacing between two accepted `WM_POWERBROADCAST` resume events:
/// `PBT_APMRESUMEAUTOMATIC` + `PBT_APMRESUMESUSPEND` (and forged alternating
/// values) are one class and produce a single refresh event.
pub(crate) const POWER_BROADCAST_COOLDOWN: std::time::Duration = std::time::Duration::from_secs(2);
/// Minimum spacing between two accepted `WM_WTSSESSION_CHANGE` unlock events.
pub(crate) const SESSION_BROADCAST_COOLDOWN: std::time::Duration =
    std::time::Duration::from_secs(1);
/// Minimum spacing between two accepted `WM_DISPLAYCHANGE` events.
pub(crate) const DISPLAY_BROADCAST_COOLDOWN: std::time::Duration =
    std::time::Duration::from_secs(1);

/// System broadcast classes forwarded from the tray host as refresh events.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BroadcastKind {
    /// `WM_DISPLAYCHANGE` (mode / resolution / DPI / topology change).
    Display,
    /// `WM_WTSSESSION_CHANGE` with `WTS_SESSION_UNLOCK`.
    Session,
    /// `WM_POWERBROADCAST` resume (`PBT_APMRESUMEAUTOMATIC` /
    /// `PBT_APMRESUMESUSPEND`).
    Power,
}

impl BroadcastKind {
    /// Cooldown for this broadcast class. Keyed by kind only: payloads and
    /// message parameters are deliberately ignored so distinct payloads (the
    /// two resume power values, or forged alternating values) cannot bypass the
    /// duplicate window.
    pub(crate) const fn cooldown(self) -> std::time::Duration {
        match self {
            BroadcastKind::Power => POWER_BROADCAST_COOLDOWN,
            BroadcastKind::Session => SESSION_BROADCAST_COOLDOWN,
            BroadcastKind::Display => DISPLAY_BROADCAST_COOLDOWN,
        }
    }
}

/// Kind-only broadcast coalescer used by the tray host's window proc.
///
/// One cooldown slot per [`BroadcastKind`]: an event is accepted only when no
/// event of the same kind was accepted within that kind's cooldown. A flood of
/// `WM_POWERBROADCAST` / `WM_WTSSESSION_CHANGE` / `WM_DISPLAYCHANGE` messages
/// (real bursts or messages forged by another local process) therefore yields
/// at most one refresh event per kind per cooldown instead of one per message.
#[derive(Clone, Copy, Debug)]
pub(crate) struct BroadcastCoalescer {
    last_display: Option<std::time::Instant>,
    last_session: Option<std::time::Instant>,
    last_power: Option<std::time::Instant>,
}

impl BroadcastCoalescer {
    pub(crate) const fn new() -> Self {
        Self {
            last_display: None,
            last_session: None,
            last_power: None,
        }
    }

    /// True when an event of `kind` should be emitted at `now`; false when an
    /// event of the same kind was already accepted inside its cooldown. A
    /// backwards clock (`now` before the stored instant) is treated as "inside
    /// the cooldown" instead of panicking.
    pub(crate) fn allow(&mut self, kind: BroadcastKind, now: std::time::Instant) -> bool {
        let slot = match kind {
            BroadcastKind::Display => &mut self.last_display,
            BroadcastKind::Session => &mut self.last_session,
            BroadcastKind::Power => &mut self.last_power,
        };
        if slot.is_some_and(|at| now.saturating_duration_since(at) < kind.cooldown()) {
            return false;
        }
        *slot = Some(now);
        true
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PacerMode {
    /// Windows compositor/VSync pacing (`DwmFlush`), with timer
    /// fallback when the compositor is unavailable.
    Compositor,
    /// High-resolution waitable timer paced at `refresh_hz`.
    Timer,
}

#[cfg(windows)]
/// Handle to the low-level mouse hook thread. Dropping/unhooking stops it.
pub struct MouseHook {
    pub(crate) thread_id: u32,
    /// Hidden hook-host window (Raw Input sink) owned by the hook thread.
    pub(crate) hwnd: isize,
    /// Manual-reset stop event shared with the hook thread; the only
    /// authoritative stop condition for its message loop.
    pub(crate) stop_event: Arc<util::StopEvent>,
    /// Signalled by the hook thread's exit guard after teardown completes (and
    /// after `HOOK_ACTIVE` is released), letting `stop()` bound its wait.
    pub(crate) done_event: Arc<util::StopEvent>,
    /// True while the hook thread's Raw Input sink is registered; cleared on
    /// teardown or when registration failed (runtime can then rely on the
    /// diagnostic probe for liveness).
    pub(crate) raw_input_registered: Arc<AtomicBool>,
    pub(crate) join: Option<JoinHandle<()>>,
}

#[cfg(windows)]
pub struct TrayIcon {
    pub(crate) hwnd: isize,
    pub(crate) thread_id: u32,
    /// Per-launch random non-zero icon id (`NOTIFYICONDATA.uID`); classic tray
    /// callbacks carry it in `wParam` and mismatches are ignored.
    pub(crate) icon_id: u32,
    /// Latest tooltip text, shared with the tray thread (for `NIM_MODIFY` and
    /// `TaskbarCreated` re-adds).
    pub(crate) shared: Arc<Mutex<String>>,
    /// Manual-reset stop event shared with the tray thread; the only
    /// authoritative stop condition for its message loop.
    pub(crate) stop_event: Arc<util::StopEvent>,
    /// Manual-reset "tray thread finished cleanup" event, signalled by the tray
    /// thread's exit guard (including early failures and panic unwinds). Lets
    /// `stop()` bound its wait instead of joining a thread that may be blocked
    /// inside a synchronous `Shell_NotifyIcon` call on a wedged shell.
    pub(crate) done_event: Arc<util::StopEvent>,
    pub(crate) join: Option<JoinHandle<()>>,
}

#[cfg(windows)]
pub struct HotkeyService {
    /// Hidden message-only control window with a random per-launch class; the
    /// hotkey is registered window-scoped on it (`RegisterHotKey(Some(hwnd), …)`),
    /// so a legitimate `WM_HOTKEY` targets this window and must match the live
    /// registration's id + virtual key + modifier bits and pass the physical
    /// key-state confirmation (the chord must actually be held).
    pub(crate) hwnd: isize,
    pub(crate) thread_id: u32,
    /// Current active hotkey id used for `RegisterHotKey` and window
    /// `WM_HOTKEY` matching. Shared with the hotkey thread so a swap updates
    /// both sides.
    pub(crate) hotkey_id: Arc<AtomicI32>,
    /// Manual-reset stop event shared with the hotkey thread; the only
    /// authoritative stop condition for its message loop.
    pub(crate) stop_event: Arc<util::StopEvent>,
    pub(crate) join: Option<JoinHandle<()>>,
}

#[cfg(windows)]
pub struct Pacer {
    /// Shared owner for the stop/done kernel events. The pacer handle and the
    /// pacer thread's exit guard each hold a clone, so on a detached stop the
    /// handles are closed when the detached thread eventually exits instead of
    /// being leaked.
    pub(crate) events: Option<Arc<pacer::PacerEvents>>,
    /// True while the pacer thread is alive; cleared on its exit path
    /// (including panic unwind via `DoneGuard`) so `is_running` never reports a
    /// dead thread.
    pub(crate) running: Arc<AtomicBool>,
    /// Mirrors whether the compositor loop is currently driving the pacer
    /// (`false` in timer mode, during timer fallback, after stop/exit/failure).
    pub(crate) compositor_active: Arc<AtomicBool>,
    pub(crate) join: Option<JoinHandle<()>>,
}

#[cfg(windows)]
#[derive(Debug)]
pub struct SingleInstance {
    pub(crate) handle: isize,
}

// ---------------------------------------------------------------------------
// System / app / monitor queries
// ---------------------------------------------------------------------------

#[cfg(windows)]
/// Monotonic milliseconds since boot (GetTickCount64).
pub fn monotonic_ms() -> u64 {
    system::monotonic_ms()
}

#[cfg(windows)]
/// Local date as `YYYY-MM-DD`.
pub fn local_date_string() -> String {
    system::local_date_string()
}

#[cfg(windows)]
/// Current display refresh rate of the primary monitor (fallback 60).
pub fn primary_refresh_hz() -> u32 {
    apps::primary_refresh_hz()
}

#[cfg(windows)]
/// Current display refresh rate of the monitor under the cursor (fallback primary).
pub fn cursor_refresh_hz() -> u32 {
    apps::cursor_refresh_hz()
}

#[cfg(windows)]
pub fn list_monitors() -> Vec<MonitorInfo> {
    apps::list_monitors()
}

#[cfg(windows)]
/// Drop cached monitor metadata and the cached primary-monitor refresh rate so
/// the next query re-enumerates the current display topology / mode / DPI.
///
/// Call on display changes (`DisplayChanged`), session unlock and system resume
/// before restarting the pacer or refreshing the hook; without it the 3 s
/// monitor cache can feed a pre-change refresh rate/geometry to the restarted
/// pacer. Also drops the hook-path target caches (which embed monitor
/// identity/height) and advances the display-cache generation so an in-flight
/// fill that read the old topology is never published (it is returned for that
/// event only, and the next event re-resolves). Also exposed for the
/// health-tick refresh path.
pub fn invalidate_monitor_cache() {
    apps::invalidate_monitor_cache();
}

#[cfg(windows)]
/// Resolve the app/window under the cursor.
pub fn app_under_cursor() -> Option<AppTarget> {
    apps::app_under_cursor()
}

#[cfg(windows)]
/// Resolve the current foreground window/app.
pub fn foreground_app() -> Option<AppTarget> {
    apps::foreground_app()
}

#[cfg(windows)]
/// Raw HWND of the current foreground window (`0` when there is none, e.g.
/// the locked desktop). Cheap identity check for runtime short-circuits that
/// only need to know whether the foreground window changed; resolve full app
/// metadata with [`foreground_app`] only when it did.
pub fn foreground_window_hwnd() -> isize {
    apps::foreground_window_hwnd()
}

#[cfg(windows)]
/// Resolve the app/window at a screen point on the hook-thread fast path
/// (lazy metadata, no `Arc` sharing). See [`app_under_cursor`] for the
/// full-resolution variant.
pub fn app_under_point(x: i32, y: i32) -> Option<AppTarget> {
    apps::app_under_point(x, y)
}

#[cfg(windows)]
/// Resolve an arbitrary HWND (root window under cursor).
pub fn app_from_hwnd(hwnd: isize) -> Option<AppTarget> {
    apps::app_from_hwnd(hwnd)
}

#[cfg(windows)]
pub fn cursor_position() -> (i32, i32) {
    apps::cursor_position()
}

#[cfg(windows)]
/// Running user-facing apps for pickers (excludes system processes and duplicates).
pub fn list_running_apps() -> Vec<RunningApp> {
    apps::list_running_apps()
}

#[cfg(windows)]
/// Scroll-capable input devices (mice/touchpads) for Device Profiles.
pub fn list_input_devices() -> Vec<InputDevice> {
    input::list_input_devices()
}

#[cfg(windows)]
/// OS "reduce motion"/animation disabled preference.
pub fn is_os_reduce_motion() -> bool {
    system::is_os_reduce_motion()
}

#[cfg(windows)]
/// True when Windows High Contrast mode is enabled
/// (`SPI_GETHIGHCONTRAST` with `HCF_HIGHCONTRASTON`). Returns `false` when the
/// query fails.
pub fn high_contrast_active() -> bool {
    system::high_contrast_active()
}

#[cfg(windows)]
/// User's Windows UI display language as a BCP-47 locale name (e.g. `"zh-CN"`,
/// `"en-US"`), from `GetUserDefaultUILanguage` with `GetUserDefaultLocaleName`
/// as fallback. Intended for fresh-install UI language selection (runtime
/// R26): normalize it to the shipped locales (`zh-CN` → `zh`, `pt-BR` →
/// `pt-BR`, unsupported → `en`) before persisting. Returns `None` if Windows
/// reports no usable locale.
pub fn system_ui_language() -> Option<String> {
    system::system_ui_language()
}

// ---------------------------------------------------------------------------
// Autostart, shell, single instance
// ---------------------------------------------------------------------------

#[cfg(windows)]
/// True when `HKCU\...\Run\SmoothScroll` points at the current executable.
pub fn autostart_enabled() -> bool {
    system::autostart_enabled()
}

#[cfg(windows)]
/// Raw `HKCU\...\Run\SmoothScroll` value, if present.
pub fn autostart_entry() -> Option<String> {
    system::autostart_entry()
}

#[cfg(windows)]
/// Enable/disable launch at login for the current executable.
pub fn set_autostart(enabled: bool) -> Result<(), String> {
    system::set_autostart(enabled)
}

#[cfg(windows)]
/// Open a folder in Explorer (creating it when missing).
pub fn open_folder(path: &Path) -> Result<(), String> {
    system::open_folder(path)
}

#[cfg(windows)]
/// Open a URL with the default browser.
pub fn open_url(url: &str) -> Result<(), String> {
    system::open_url(url)
}

#[cfg(windows)]
/// Acquire a named single-instance lock.
///
/// Legacy wrapper: returns `Some(instance)` only when this process created/owns
/// the named mutex, and `None` both when another instance already owns it
/// (`AlreadyRunning`) and when `CreateMutexW` failed (`Error`). Prefer
/// [`acquire_single_instance_status`], which distinguishes the two cases.
pub fn acquire_single_instance(name: &str) -> Option<SingleInstance> {
    system::acquire_single_instance(name)
}

#[cfg(windows)]
/// Ask the already-running instance to show settings, authenticating with the
/// per-launch `cookie` (`spawn_tray_with_cookie_and_instance`). Returns true when a tray
/// host window was found and the message was posted; the host ignores the post
/// if the cookie does not match.
pub fn signal_existing_instance_with_cookie(cookie: u64) -> bool {
    system::signal_existing_instance_with_cookie(cookie)
}

#[cfg(windows)]
/// Like [`signal_existing_instance_with_cookie`], but addresses the tray host
/// for `instance` (`SmoothScrollTrayHostNative_<instance>`; `""` = default
/// class). Use this when runtimes are isolated by config directory.
pub fn signal_existing_instance_with_cookie_and_instance(cookie: u64, instance: &str) -> bool {
    system::signal_existing_instance_with_cookie_and_instance(cookie, instance)
}

#[cfg(windows)]
/// Ask the running tray host to quit gracefully, authenticating with the
/// per-launch `cookie`. Used by the on-demand UI child process when the user
/// chooses "Quit SmoothScroll" in the tray panel. Returns true when a tray host
/// window was found and the message was posted; the host ignores a wrong cookie.
pub fn signal_runtime_quit_with_cookie(cookie: u64) -> bool {
    system::signal_runtime_quit_with_cookie(cookie)
}

#[cfg(windows)]
/// Like [`signal_runtime_quit_with_cookie`], but addresses the tray host for
/// `instance` (`SmoothScrollTrayHostNative_<instance>`; `""` = default class).
pub fn signal_runtime_quit_with_cookie_and_instance(cookie: u64, instance: &str) -> bool {
    system::signal_runtime_quit_with_cookie_and_instance(cookie, instance)
}

#[cfg(windows)]
impl SingleInstance {
    /// Release the lock explicitly (equivalent to dropping the value).
    pub fn release(self) {}
}

// ---------------------------------------------------------------------------
// Cross-process locks, process liveness, foreground activation
// ---------------------------------------------------------------------------

// The implementations (and their detailed docs) live in `system`; re-export
// them at the crate root so app/runtime code uses `smoothscroll_platform::*`.
#[cfg(windows)]
pub use system::{
    acquire_file_lock, acquire_named_mutex, acquire_single_instance_status, activate_raw_window,
    allow_any_foreground, current_modifier_state, process_alive, FileLock, NamedMutex,
    NamedMutexLock, SingleInstanceAcquire,
};

// ---------------------------------------------------------------------------
// Mouse hook + wheel emission
// ---------------------------------------------------------------------------

#[cfg(windows)]
/// Install a WH_MOUSE_LL hook on a dedicated thread with a message loop.
///
/// `on_event` runs on the hook thread and MUST return quickly. Return `true` to
/// swallow the wheel event (the callback will normally emit smoothed output via
/// [`emit_wheel`] from the pacer/app thread); return `false` to pass it through
/// unchanged. `SendInput` should not be called from inside the callback itself.
///
/// Only WM_MOUSEWHEEL / WM_MOUSEHWHEEL are reported. Injected events are
/// reported with `injected = true` so the callback can recognize our own marker
/// (`extra_info == WHEEL_MARKER`). Our own marker frames carry only the cheap
/// fields: `extra_info`/`injected`/position/delta/time are populated, while
/// `target`, `device_key`, `touchpad_device` and `modifiers` are skipped
/// (`None`/`false`/default) so emitted output never pays target-resolution cost
/// on the hook thread. Foreign injected non-marker events also skip target
/// resolution (`target = None`); `--allow-injected` resolves the cursor target
/// in the runtime callback via `app_under_cursor()`. Physical events are
/// resolved lazily on the hook path.
///
/// The hook thread also registers a Raw Input sink, so physical events carry
/// `device_key` and `touchpad_device` from the last device that generated input.
///
/// [`hook_event_count`] counts every hook callback invocation (all mouse
/// events, not just wheels) so callers can detect a silently removed hook.
pub fn spawn_mouse_hook<F>(on_event: F) -> Result<MouseHook, String>
where
    F: Fn(RawWheelEvent) -> bool + Send + 'static,
{
    hooks::spawn_mouse_hook(on_event)
}

#[cfg(windows)]
impl MouseHook {
    /// Unhook, stop the thread and join it. Dropping has the same effect.
    pub fn stop(mut self) {
        hooks::stop_mouse_hook(&mut self);
    }

    /// True while the hook thread owned by this handle is still alive (the
    /// thread has not exited/panicked and `stop()` has not taken the join
    /// handle). A silent OS hook removal is detected by the runtime's liveness
    /// counters, not by this method.
    pub fn is_running(&self) -> bool {
        self.join.as_ref().is_some_and(|j| !j.is_finished()) && !self.done_event.is_signaled()
    }

    /// True when the hook thread's Raw Input sink is currently registered.
    /// `false` when `RegisterRawInputDevices` failed at startup (the low-level
    /// hook still works) or after teardown; the runtime can then fall back to
    /// the one-shot diagnostic probe for liveness.
    pub fn raw_input_registered(&self) -> bool {
        self.raw_input_registered
            .load(std::sync::atomic::Ordering::Acquire)
    }
}

#[cfg(windows)]
/// Process-wide count of low-level mouse hook callback invocations.
///
/// Incremented for every mouse event the hook sees — movement, buttons, wheel,
/// foreign and our own `WHEEL_MARKER` frames/moves — before any filtering.
/// Process lifetime only (monotonic, wrapping `u64`; not reset on reinstall).
/// If cursor movement, physical mouse Raw Input activity
/// ([`raw_mouse_activity_count`]) or wheel activity is observed but this count
/// does not advance, the OS has silently removed the hook: drop the old
/// [`MouseHook`] (its thread exits and the single-active guard clears) and call
/// [`spawn_mouse_hook`] again from a non-hook thread.
pub fn hook_event_count() -> u64 {
    hooks::hook_event_count()
}

#[cfg(windows)]
/// Process-wide count of wheel events the hook callback **swallowed** (returned
/// non-zero, so Windows does not deliver the original wheel to the target
/// window). Monotonic, wrapping `u64`; never reset.
///
/// Only incremented when the user callback returns `Some(true)`; pass-through
/// and panics do not count. The probe compares this counter across a swallow
/// phase to verify the hook actually swallows the marker event instead of only
/// observing it.
pub fn hook_swallowed_count() -> u64 {
    hooks::hook_swallowed_count()
}

#[cfg(windows)]
/// Process-wide count of physical mouse Raw Input events (`RIM_TYPEMOUSE`
/// with a real device handle: movement, buttons and wheel). Monotonic, wrapping
/// `u64`; never reset.
///
/// Incremented on the hook thread's hidden Raw Input sink window independently
/// of `WH_MOUSE_LL`: injected input (`SendInput`) carries a NULL `hDevice` and
/// is not counted, and touchpad HID contact reports (`RIM_TYPEHID`) are not
/// counted. The runtime compares this with [`hook_event_count`] to detect a
/// silently removed low-level hook from real user activity — with no periodic
/// synthetic wheel or mouse probe that apps could observe or that would reset
/// the Windows idle timer; a one-shot same-position marker probe confirms only
/// a suspected removal before reinstalling.
pub fn raw_mouse_activity_count() -> u64 {
    input::raw_mouse_activity_count()
}

#[cfg(windows)]
/// Count of hook callbacks whose target resolution + user callback took at
/// least 50 ms (process-wide, monotonic; not reset on hook reinstall).
///
/// A rising count means the hook thread is approaching the OS
/// `LowLevelHooksTimeout` (where Windows silently removes the hook): check the
/// app callback and target-resolution cost. No logging happens on the hook
/// thread; poll this from the runtime.
pub fn hook_slow_callback_count() -> u64 {
    hooks::hook_slow_callback_count()
}

#[cfg(windows)]
/// All-time maximum observed hook callback duration (target resolution + user
/// callback) in whole milliseconds. Process-wide, monotonic. `0` means every
/// callback so far completed in under 1 ms.
pub fn hook_max_callback_ms() -> u32 {
    hooks::hook_max_callback_ms()
}

#[cfg(windows)]
/// Diagnostic round-trip liveness probe for the low-level mouse hook.
///
/// Injects one **same-position** absolute marker mouse move ([`WHEEL_MARKER`])
/// and returns `true` iff [`hook_event_count`] advances within ~250 ms. The
/// cursor does not move, Windows delivers no `WM_MOUSEMOVE` to the target
/// window, and the hook swallows the marker move on the fast path; unlike the
/// former zero-delta/±1 wheel probe, apps see no wheel event at all. `false`
/// means the hook is gone/removed — or that the injection itself was blocked
/// (e.g. an elevated foreground window under UIPI) — so only repeated `false`
/// results should be treated as an unhealthy hook.
///
/// Runtime hook health never calls this periodically: any `SendInput` resets
/// the Windows idle timer (keeping the machine awake), so normal liveness
/// compares [`raw_mouse_activity_count`] with [`hook_event_count`] from real
/// user input. The runtime calls this one-shot only to confirm a suspected
/// removal before reinstalling (see `runtime/health.rs`,
/// `confirm_suspected_hook_removal`); the probe crate and tests use it too.
pub fn probe_mouse_hook_alive() -> bool {
    hooks::probe_mouse_hook_alive()
}

#[cfg(windows)]
/// Inject a wheel event at the current cursor position with `SendInput`.
/// Uses `WHEEL_MARKER` in `dwExtraInfo`. Returns true on success.
pub fn emit_wheel(axis: Axis, delta: i32) -> bool {
    hooks::emit_wheel(axis, delta)
}

#[cfg(windows)]
/// Inject a wheel event like [`emit_wheel`], but first release the physically
/// held modifiers selected by `modifier_mask` ([`NEUTRALIZE_CTRL`],
/// [`NEUTRALIZE_ALT`], [`NEUTRALIZE_SHIFT`]) with synthetic key-up input, then
/// emit the wheel, then restore a key-down for only the modifiers that were
/// released (even if the wheel send fails). Returns true only when the wheel
/// `SendInput` was reported inserted; restoration is best-effort. Callers
/// decide which events use this (normal/zoom events are not neutralized here).
pub fn emit_wheel_neutralized(axis: Axis, delta: i32, modifier_mask: u32) -> bool {
    hooks::emit_wheel_neutralized(axis, delta, modifier_mask)
}

#[cfg(windows)]
/// Alternative delivery: post WM_MOUSEWHEEL / WM_MOUSEHWHEEL directly to an
/// HWND. Used only as a fallback for targets where SendInput is ignored.
pub fn emit_wheel_post(hwnd: isize, axis: Axis, delta: i32) -> bool {
    hooks::emit_wheel_post(hwnd, axis, delta)
}

// ---------------------------------------------------------------------------
// Tray icon + hotkey + pacer
// ---------------------------------------------------------------------------

#[cfg(windows)]
/// Create the notification-area icon on a dedicated thread for a specific
/// `instance`, with a per-launch `cookie` and a random per-launch icon id.
///
/// `instance` selects the tray host window class: `""` uses the default
/// [`TRAY_WINDOW_CLASS`]; otherwise the class is
/// `SmoothScrollTrayHostNative_<instance>` (sanitized to ASCII alphanumeric /
/// `_` / `-`, max 64 chars). This keeps `FindWindowW`-based signalling isolated
/// between runtimes using different config directories. The cookie gates
/// `TRAY_SHOW_SETTINGS_MESSAGE` / `TRAY_QUIT_MESSAGE`; the random icon id gates
/// tray callbacks (see [`TrayIcon::icon_id`]).
pub fn spawn_tray_with_cookie_and_instance(
    icon_rgba: Vec<u8>,
    size: u32,
    tooltip: &str,
    cookie: u64,
    instance: &str,
) -> Result<(TrayIcon, Receiver<TrayEvent>), String> {
    tray::spawn_tray_with_cookie_and_instance(icon_rgba, size, tooltip, cookie, instance)
}

#[cfg(windows)]
impl TrayIcon {
    /// Random per-launch non-zero tray icon id (`NOTIFYICONDATA.uID`). Classic
    /// tray callback messages carry this id in `wParam`; the tray host ignores
    /// callbacks with any other id. Useful for tests/simulations that post tray
    /// callback messages.
    pub fn icon_id(&self) -> u32 {
        self.icon_id
    }

    /// Update the hover tooltip (best-effort; truncated to the 127-character
    /// `NOTIFYICONDATAW.szTip` limit). The internal tray message carries this
    /// host's random icon id in `wParam`; the tray proc ignores tooltip posts
    /// with any other id, so forged tooltip messages cannot force shell calls.
    pub fn set_tooltip(&self, tooltip: &str) {
        tray::set_tray_tooltip(self, tooltip);
    }

    /// Remove the icon, destroy the host window, stop the thread and join it.
    /// Dropping has the same effect.
    pub fn stop(mut self) {
        tray::stop_tray(&mut self);
    }
}

#[cfg(windows)]
/// Start the global hotkey thread. The service is always returned; call
/// [`HotkeyService::is_available`] to detect that the thread/hidden control
/// window could not start (in that case `set` returns an error and no hotkey is
/// registered), and [`HotkeyService::set`] to register the configured
/// accelerator and surface registration errors (already in use, invalid, etc.).
pub fn spawn_hotkey() -> (HotkeyService, Receiver<()>) {
    hotkey::spawn_hotkey()
}

#[cfg(windows)]
impl HotkeyService {
    /// True when the hotkey thread and its hidden message-only control window
    /// started (so `set` can register/unregister an accelerator). `false` for
    /// the unavailable service returned when thread/host creation failed; a
    /// runtime can treat that as terminal (no hotkey will ever register).
    pub fn is_available(&self) -> bool {
        self.hwnd != 0
    }

    /// True while the hotkey thread owned by this service is still alive (the
    /// thread has not exited/panicked and `stop()` has not taken the join
    /// handle). `false` for the unavailable service.
    pub fn is_running(&self) -> bool {
        self.join.as_ref().is_some_and(|j| !j.is_finished())
    }

    /// Register (or replace) the global accelerator, e.g. `Ctrl+Alt+S`.
    ///
    /// An empty/whitespace accelerator unregisters any active hotkey and returns
    /// `Ok(())` (used to disable the global hotkey). Returns invalid-accelerator
    /// and Win32 registration errors (already in use, etc.) as readable text.
    /// The previous accelerator is unregistered first; when the new one cannot
    /// be registered the previous working accelerator is restored (when there
    /// was one), so a failed change never silently disables the hotkey.
    /// Registration is window-scoped on the hidden message-only host: a
    /// `WM_HOTKEY` is honoured only when its id, virtual key and modifier bits
    /// all match the live registration *and* the chord is physically held
    /// (registered modifiers down; bare F-keys must be down). This rejects
    /// forged `PostMessage` posts that guess the id while the user is idle; a
    /// real chord injected with `SendInput` is real input and passes.
    pub fn set(&self, accelerator: &str) -> Result<(), String> {
        hotkey::set_hotkey(self, accelerator)
    }

    /// Unregister the hotkey, stop the thread and join it. Dropping has the
    /// same effect.
    pub fn stop(mut self) {
        hotkey::stop_hotkey(&mut self);
    }
}

#[cfg(windows)]
/// Spawn a pacing thread calling `on_tick` at the display cadence. In
/// `Compositor` mode it waits on the DWM compositor (`DwmFlush`), falling back
/// to a high-resolution timer automatically when unavailable.
///
/// Pass `Some(active)` + `Some(wake)` to idle-gate the pacer: it only runs
/// while motion is active and otherwise blocks on the wake event (no idle
/// `DwmFlush`/timer wakeups). If `active` is `Some` but `wake` is `None` (event
/// creation failed), the pacer degrades to a low-rate idle poll of `active` and
/// still never runs `DwmFlush`/timer frames while idle. With `active = None` it
/// runs continuously (used by the platform probe).
///
/// In `Compositor` mode, if `DwmFlush` fails twice the pacer falls back to the
/// high-resolution timer and keeps pacing; while motion is active it probes
/// `DwmFlush` again about every 2 s and returns to compositor pacing as soon as
/// one succeeds (never while idle-gated).
///
/// A panic in `on_tick` (or anywhere else in the pacer thread) unwinds the
/// thread cleanly and clears `is_running()`/`is_compositor_active()` via its
/// exit guard; `stop()` then joins promptly. Callers can detect the dead pacer
/// through `is_running()` and restart it.
pub fn spawn_pacer<F>(
    mode: PacerMode,
    refresh_hz: u32,
    active: Option<Arc<AtomicBool>>,
    wake: Option<PacerWake>,
    on_tick: F,
) -> Pacer
where
    F: FnMut() + Send + 'static,
{
    pacer::spawn_pacer(mode, refresh_hz, active, wake, on_tick)
}

#[cfg(windows)]
impl Pacer {
    /// Signal the pacer to stop and join the thread. Dropping has the same
    /// effect. Returns within a frame (compositor mode) or a few ms (timer); if
    /// `DwmFlush` is stuck because DWM stopped composing, the wait is bounded
    /// (the thread is detached instead of hanging the caller).
    pub fn stop(mut self) {
        pacer::stop_pacer(&mut self);
    }

    /// True while a live pacer thread is owned by this handle. `false` after
    /// `stop()`, when the pacer could not be started (event creation/thread
    /// spawn failure), or as soon as the pacer thread exits on its own
    /// (including a panic in the user callback, which unwinds the thread): the
    /// thread clears a shared running flag on every exit path. Callers can
    /// surface that as a runtime error or restart the pacer, instead of
    /// assuming smoothing is active.
    pub fn is_running(&self) -> bool {
        self.join.is_some() && self.running.load(std::sync::atomic::Ordering::Acquire)
    }

    /// True while the compositor loop is driving the pacer (requested
    /// `Compositor` mode and not in timer fallback). Seeded `true` when a
    /// compositor pacer spawns (including while idle-gated), becomes `false`
    /// while in timer fallback, stays `false` in `Timer` mode and on failed
    /// start, and flips back to `true` when the ~2 s retry reaches `DwmFlush`
    /// again. Cleared when the pacer thread exits (stop, failure, or panic), so
    /// it is never left stale `true` for a dead thread.
    pub fn is_compositor_active(&self) -> bool {
        self.compositor_active
            .load(std::sync::atomic::Ordering::Acquire)
    }
}

#[cfg(test)]
mod broadcast_coalescer_tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn resume_pair_and_alternating_power_storm_yield_one_event() {
        let t0 = Instant::now();
        let mut c = BroadcastCoalescer::new();
        // Real resume: PBT_APMRESUMEAUTOMATIC followed by PBT_APMRESUMESUSPEND
        // (or any forged alternating payload values) are one class.
        assert!(c.allow(BroadcastKind::Power, t0));
        for step in [1u64, 10, 500, 1999] {
            assert!(
                !c.allow(BroadcastKind::Power, t0 + Duration::from_millis(step)),
                "power resume inside the 2 s cooldown must coalesce (t+{step} ms)"
            );
        }
        // At the cooldown boundary a later, genuine resume is accepted again.
        assert!(c.allow(BroadcastKind::Power, t0 + POWER_BROADCAST_COOLDOWN));
        assert!(!c.allow(
            BroadcastKind::Power,
            t0 + POWER_BROADCAST_COOLDOWN + Duration::from_millis(1)
        ));
    }

    #[test]
    fn fixed_payload_rate_limit_is_kind_cooldown() {
        let t0 = Instant::now();
        let mut c = BroadcastCoalescer::new();
        // A steady stream of the same message every 100 ms yields 1 event/s
        // (display cooldown), not 10/s.
        let mut accepted = 0;
        for i in 0..=20u64 {
            if c.allow(BroadcastKind::Display, t0 + Duration::from_millis(i * 100)) {
                accepted += 1;
            }
        }
        assert_eq!(accepted, 3, "0 ms, 1000 ms and 2000 ms are accepted");

        let mut s = BroadcastCoalescer::new();
        let mut unlock_accepted = 0;
        for i in 0..=10u64 {
            if s.allow(BroadcastKind::Session, t0 + Duration::from_millis(i * 100)) {
                unlock_accepted += 1;
            }
        }
        assert_eq!(unlock_accepted, 2, "0 ms and 1000 ms are accepted");
    }

    #[test]
    fn kinds_have_independent_cooldowns_and_never_panic_on_backwards_clock() {
        let t0 = Instant::now();
        let mut c = BroadcastCoalescer::new();
        // One event of each kind at t0 passes; different kinds do not starve
        // each other (e.g. display change right after a resume).
        assert!(c.allow(BroadcastKind::Power, t0));
        assert!(c.allow(BroadcastKind::Session, t0));
        assert!(c.allow(BroadcastKind::Display, t0));
        assert!(!c.allow(BroadcastKind::Power, t0 + Duration::from_millis(5)));
        assert!(!c.allow(BroadcastKind::Session, t0 + Duration::from_millis(5)));
        assert!(!c.allow(BroadcastKind::Display, t0 + Duration::from_millis(5)));
        // Backwards clock: treated as inside the cooldown, no panic.
        if let Some(earlier) = t0.checked_sub(Duration::from_millis(50)) {
            assert!(!c.allow(BroadcastKind::Power, earlier));
        }
    }
}
