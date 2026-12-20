//! Long-lived tray runtime: owns the Win32 mouse hook, engine worker, pacer,
//! tray icon, global hotkey and settings persistence. The eframe UI runs on a
//! separate, on-demand thread (see `ui::run`) so background memory stays low
//! while only the tray is active.
//!
//! Split by concern: [`wake`] (event-driven loop timeout/wait), [`main_loop`]
//! (event intake and periodic checks), [`health`] (hook/session health,
//! display, foreground), [`hook`] (hook install + callback), [`pacer`] (pacer
//! lifecycle), [`snapshot`] (`ui-runtime.json` publish/apply), [`settings`]
//! (settings reload, toggle save/retry, hotkey/tooltip, stats) and
//! [`ui_child`] (on-demand UI child spawn/forward/watchdog and preview).

use smoothscroll_platform as platform;
use smoothscroll_platform::{AppTarget, TrayEvent};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, RwLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use crate::config::{self, AppPaths, SettingsSaveOutcome};
use crate::engine_worker::{spawn_engine_worker, EngineMsg};
use crate::shared::{RuntimeFile, Shared};

mod health;
mod hook;
mod main_loop;
mod pacer;
mod settings;
mod snapshot;
#[cfg(test)]
mod tests;
mod ui_child;
mod wake;

pub(crate) use snapshot::apply_runtime_file;
use ui_child::{run_ui_child, run_ui_only};

#[derive(Clone, Debug, Default)]
pub struct Args {
    pub config_dir: Option<String>,
    pub ui_only: bool,
    pub show_settings: bool,
    pub tray_panel: bool,
    pub allow_injected: bool,
    pub no_single_instance: bool,
    pub topmost: bool,
    pub no_auto_close: bool,
    pub version: bool,
    pub minimized: bool,
    /// Open a specific settings tab (used by screenshot tests).
    pub tab: Option<String>,
    /// Scroll the settings content to this offset on first frame.
    pub scroll: f32,
    /// Internal: run as the on-demand UI child process for an existing runtime.
    pub ui_child: bool,
    /// Internal: runtime PID passed to the UI child so it can exit if the
    /// runtime is hard-killed instead of leaving an orphan settings window.
    pub parent_pid: Option<u32>,
    pub cursor: (i32, i32),
    pub work: (i32, i32, i32, i32),
    pub dpi: u32,
}

const OWN_MARKER: usize = platform::WHEEL_MARKER;
/// A stats-reset request older than this is ignored (e.g. left behind by an
/// orphaned UI child from a previous runtime session).
const STATS_RESET_REQUEST_MAX_AGE_MS: i64 = 15_000;
/// Hook health checks run about once per second; display refresh is polled every
/// two seconds. Stall reinstall needs 2 consecutive "cursor moved, no hook
/// events" checks and is rate-limited to one reinstall per 5 s.
const HOOK_HEALTH_INTERVAL: Duration = Duration::from_millis(1000);
const DISPLAY_REFRESH_INTERVAL: Duration = Duration::from_millis(2000);
const HOOK_REINSTALL_COOLDOWN: Duration = Duration::from_millis(5000);
const HOOK_MISSING_RETRY: Duration = Duration::from_millis(5000);
/// Runtime-owned `enabled` toggle saves wait at most this long for the
/// cross-process settings lock; on timeout/failure the optimistic toggle stays
/// pending and is retried with backoff instead of stalling the runtime loop.
const TOGGLE_SAVE_LOCK_TIMEOUT: Duration = Duration::from_millis(300);
/// Periodic fallback cadences. The main loop now blocks on the named main wake
/// event and computes its timeout from the next due deadline
/// ([`wake::next_loop_wait_ms`]); these gates still run whenever the loop wakes or a
/// deadline is due, so a missed event degrades to the old polling latency.
/// The 300 ms file poll is the fallback for a UI child save / stats-reset
/// request when the event is unavailable; while a UI child is alive the loop
/// wakes at least every 300 ms so it stays effective. Tray-only the loop wakes
/// at most every 1 s (event wake covers tray/hotkey; the 300 ms file gate only
/// runs on those wakeups, so an external settings edit converges within ~1 s).
const FILE_POLL_INTERVAL_UI: Duration = Duration::from_millis(300);
/// UI-child foreground/current-app poll (previously 150 ms).
const FOREGROUND_POLL_INTERVAL_UI: Duration = Duration::from_millis(300);
/// Reuse the last foreground resolution while the foreground window HWND is
/// unchanged for up to this long: skips the HWND -> PID -> exe/title/UWP
/// resolution on the UI-open 300 ms poll and the 1 s health check. A change of
/// foreground window (including the lock screen), an unknown HWND (0) or an
/// expired entry forces a full resolve.
const FOREGROUND_CACHE_TTL: Duration = Duration::from_secs(5);
/// Tray-only OS reduce-motion poll: 1 s matches the idle wake cadence instead
/// of waking the loop 4x/s.
const REDUCE_MOTION_POLL_INTERVAL_IDLE: Duration = Duration::from_millis(1000);
/// `ui-runtime.json` publish cadence while a UI child is alive; matched to the
/// 300 ms UI loop wake so a changed snapshot is written (and the UI woken) on
/// the same wakeup that observed the change.
const RUNTIME_SNAPSHOT_INTERVAL: Duration = Duration::from_millis(300);
/// Stats save cadence.
const STATS_SAVE_INTERVAL: Duration = Duration::from_millis(1000);
/// Main-loop wait bounds (see [`wake::next_loop_wait_ms`]): max 300 ms while a UI
/// child is alive (file poll / snapshot / child reap fallbacks), max 1000 ms
/// tray-only, always at least 1 ms so an overdue deadline never busy-spins.
const UI_LOOP_MAX_WAIT_MS: u32 = 300;
const IDLE_LOOP_MAX_WAIT_MS: u32 = 1000;
const MIN_LOOP_WAIT_MS: u32 = 1;
const MAX_LOOP_WAIT_MS: u32 = 1000;

pub fn run(args: Args) -> i32 {
    if args.ui_child {
        return run_ui_child(args);
    }
    if args.ui_only {
        return run_ui_only(args);
    }
    let paths = AppPaths::resolve(args.config_dir.as_deref());
    if let Err(err) = paths.ensure_dirs() {
        eprintln!("SmoothScroll: cannot create config directory: {err}");
        return 1;
    }

    // Single instance: a second normal launch asks the running tray runtime
    // to open settings, then exits. UI children use `--ui-child` and bypass
    // this mutex.
    let _instance = if !args.no_single_instance {
        match platform::acquire_single_instance("SmoothScrollNative") {
            Some(instance) => Some(instance),
            None => {
                signal_existing_runtime(&paths);
                return 0;
            }
        }
    } else {
        None
    };

    // Random per-runtime tray cookie: second instances and the UI child read
    // `runtime-cookie` to address this runtime's tray host window. Written
    // after the single-instance mutex so a second launch never overwrites it.
    let runtime_cookie = config::generate_runtime_cookie();
    match config::write_runtime_cookie(&paths, runtime_cookie) {
        Ok(()) => {}
        Err(err) => paths.log(&format!("runtime cookie: write failed: {err}")),
    }
    // A snapshot/request left by a previous session is stale; the runtime
    // rewrites ui-runtime only while a UI child is alive and ui-request only
    // when forwarding to a live child.
    let _ = std::fs::remove_file(paths.config_dir.join("ui-runtime.json"));
    let _ = std::fs::remove_file(paths.config_dir.join("ui-request.json"));

    let (shared, loaded) = load_shared(&paths, &args);
    paths.log(&format!(
        "startup: schema={} loaded_from_disk={} write_locked={}",
        loaded.settings.settings_schema_version,
        loaded.loaded_from_disk,
        loaded.write_lock.is_some()
    ));

    // Keep `start_with_os` and the HKCU Run value in sync on every runtime
    // start — but only for the default config directory. A custom
    // `--config-dir` (portable/scratch/e2e run) must never rewrite or delete
    // the production Run entry, and the Run value (exe path only) cannot
    // represent a custom config dir anyway, so skip reconciliation entirely.
    if config::is_custom_config_dir(&paths.config_dir) {
        paths.log(&format!(
            "autostart: skipped HKCU Run reconciliation (custom --config-dir {})",
            paths.config_dir.display()
        ));
    } else {
        // Migrated v1.41 configs often have start_with_os=true while the old
        // app's Run entry was removed when the old install was deleted, which
        // made the UI show "on" but nothing launched at login. Conversely, a
        // stale Run value must not survive an explicit "off" preference.
        let want_autostart = loaded.settings.start_with_os;
        let targets_self = platform::autostart_enabled();
        let has_entry = platform::autostart_entry().is_some();
        if want_autostart && !targets_self {
            match platform::set_autostart(true) {
                Ok(()) => paths.log("autostart: enabled HKCU Run -> current exe"),
                Err(err) => paths.log(&format!("autostart: enable failed: {err}")),
            }
        } else if !want_autostart && has_entry {
            match platform::set_autostart(false) {
                Ok(()) => paths.log("autostart: removed stale HKCU Run entry"),
                Err(err) => paths.log(&format!("autostart: disable failed: {err}")),
            }
        }
    }

    let routing = Arc::new(RwLock::new(Arc::new(loaded.settings.clone())));
    let os_reduce = Arc::new(AtomicBool::new(platform::is_os_reduce_motion()));
    let active = Arc::new(AtomicBool::new(false));
    // UI child PID shared with the mouse-hook callback and foreground polling:
    // the on-demand UI is a separate process with the same exe name, so its PID
    // must be treated as "own window" just like the runtime's own PID.
    let ui_child_pid = Arc::new(AtomicU32::new(0));
    let settings_mtime = file_mtime_opt(&paths.settings);

    let mut runtime = Runtime {
        args: args.clone(),
        paths,
        shared: shared.clone(),
        routing,
        os_reduce,
        active,
        wake: None,
        main_wake: None,
        ui_wake: None,
        wheel_tx: None,
        engine_thread: None,
        hook: None,
        pacer: None,
        pacer_compositor: false,
        tray: None,
        tray_rx: None,
        hotkey: None,
        hotkey_rx: None,
        cookie: runtime_cookie,
        ui_child: None,
        ui_child_pid,
        dirty: false,
        pending_enabled: None,
        save_failures: 0,
        dirty_since: None,
        hotkey_applied: None,
        pacer_refresh_hz: 0,
        last_health_check: Instant::now(),
        last_hook_event_count: platform::hook_event_count(),
        last_cursor_pos: platform::cursor_position(),
        raw_hook_liveness: health::RawHookTracker::new(
            platform::raw_mouse_activity_count(),
            platform::hook_event_count(),
        ),
        last_slow_hook_count: platform::hook_slow_callback_count(),
        last_hook_max_callback_ms: platform::hook_max_callback_ms(),
        hook_stall_checks: 0,
        hook_last_reinstall: Instant::now() - HOOK_REINSTALL_COOLDOWN,
        hook_last_install: Instant::now() - HOOK_MISSING_RETRY,
        session_locked: false,
        last_display_check: Instant::now(),
        last_stats_rev: shared.stats_rev(),
        last_stats_check: Instant::now(),
        last_foreground_poll: Instant::now() - Duration::from_secs(10),
        last_foreground_hwnd: 0,
        last_foreground_resolve: Instant::now() - FOREGROUND_CACHE_TTL,
        foreground_locked: false,
        foreground_elevated: false,
        foreground_app: None,
        settings_mtime,
        last_file_poll: Instant::now(),
        last_runtime_write: Instant::now() - Duration::from_secs(10),
        last_runtime_file: None,
    };

    runtime.start_runtime();
    runtime.main_loop()
}

fn load_shared(paths: &AppPaths, args: &Args) -> (Arc<Shared>, config::LoadedSettings) {
    let loaded = config::load_settings(&paths.settings, paths);
    let today = platform::local_date_string();
    let stats = config::load_stats(&paths.stats, &today);
    if !args.ui_only && !args.ui_child && config::drop_legacy_persisted_keys(paths, &loaded, &stats)
    {
        paths.log("config: dropped legacy touchpad_acceleration_factor/profile_switches keys");
    }
    let shared = Shared::new(
        loaded.settings.clone(),
        stats,
        loaded.write_lock.clone(),
        paths.config_dir.clone(),
        paths.log_file.clone(),
    );
    {
        let mut inner = shared.lock();
        inner.topmost = args.topmost;
        inner.no_auto_close = args.no_auto_close;
        inner.os_reduce_motion = platform::is_os_reduce_motion();
        inner.initial_scroll = args.scroll;
        // Preview (`--ui-only`) never persists settings, so it must not touch
        // the registry either; the real runtime/UI child may reconcile only
        // for the default config directory.
        inner.autostart_allowed = !args.ui_only && !config::is_custom_config_dir(&paths.config_dir);
        if let Some(tab) = &args.tab {
            inner.active_tab = crate::shared::Tab::parse(tab);
        }
    }
    (shared, loaded)
}

fn file_mtime_opt(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).ok().and_then(|m| m.modified().ok())
}

struct Runtime {
    args: Args,
    paths: AppPaths,
    shared: Arc<Shared>,
    /// Hot-path routing snapshot read by the mouse-hook callback: the inner
    /// `Arc<AppSettings>` is replaced by pointer swap under a short write lock,
    /// so hook callbacks only clone a pointer under a read lock.
    routing: Arc<RwLock<Arc<smoothscroll_core::settings::AppSettings>>>,
    os_reduce: Arc<AtomicBool>,
    active: Arc<AtomicBool>,
    wake: Option<platform::PacerWake>,
    /// Auto-reset main wake event; also installed process-wide through
    /// `platform::set_main_wake` so tray/hotkey threads and the UI child can
    /// wake the main loop immediately.
    main_wake: Option<platform::WakeEvent>,
    /// Auto-reset UI wake event signaled when `ui-runtime.json` changes or a
    /// forwarded UI request is written for the live UI child.
    ui_wake: Option<platform::WakeEvent>,
    wheel_tx: Option<Sender<EngineMsg>>,
    engine_thread: Option<JoinHandle<()>>,
    hook: Option<platform::MouseHook>,
    pacer: Option<platform::Pacer>,
    pacer_compositor: bool,
    tray: Option<platform::TrayIcon>,
    tray_rx: Option<Receiver<TrayEvent>>,
    hotkey: Option<platform::HotkeyService>,
    hotkey_rx: Option<Receiver<()>>,
    /// Cookie passed to the tray host; second instances / UI quit messages must
    /// carry the same value (read from `runtime-cookie`).
    cookie: u64,
    ui_child: Option<std::process::Child>,
    /// PID of the live UI child (0 when none). Shared with the hook callback
    /// and foreground poll so the child's windows count as own windows.
    ui_child_pid: Arc<AtomicU32>,
    dirty: bool,
    /// Runtime-owned `enabled` value waiting to be merged onto latest disk
    /// settings after a failed toggle save.
    pending_enabled: Option<bool>,
    save_failures: u32,
    dirty_since: Option<Instant>,
    /// Last `(enable_global_hotkey, hotkey_accelerator)` applied to the hotkey
    /// service, so unrelated settings reloads do not re-register it.
    hotkey_applied: Option<(bool, String)>,
    pacer_refresh_hz: u32,
    last_health_check: Instant,
    last_hook_event_count: u64,
    last_cursor_pos: (i32, i32),
    /// Physical Raw Input vs low-level hook callback liveness tracker; a
    /// silently removed hook is detected from real mouse activity (no
    /// synthetic wheel/move probe is injected, so apps and the Windows idle
    /// timer are never touched while idle).
    raw_hook_liveness: health::RawHookTracker,
    last_slow_hook_count: u64,
    last_hook_max_callback_ms: u32,
    hook_stall_checks: u8,
    hook_last_reinstall: Instant,
    hook_last_install: Instant,
    session_locked: bool,
    last_display_check: Instant,
    /// Stats revision last persisted to `stats.json` (or observed at startup).
    last_stats_rev: u64,
    last_stats_check: Instant,
    last_foreground_poll: Instant,
    /// Foreground-window cache: full `foreground_app()` resolution only runs
    /// when the HWND changed, is unknown (0), or the cached result is older
    /// than [`FOREGROUND_CACHE_TTL`].
    last_foreground_hwnd: isize,
    last_foreground_resolve: Instant,
    foreground_locked: bool,
    /// Foreground window belongs to an elevated (higher-integrity) process.
    /// UIPI keeps `WH_MOUSE_LL` from receiving input aimed at it while Raw
    /// Input and the cursor still move, so hook-health checks pause.
    foreground_elevated: bool,
    foreground_app: Option<AppTarget>,
    settings_mtime: Option<SystemTime>,
    last_file_poll: Instant,
    last_runtime_write: Instant,
    last_runtime_file: Option<RuntimeFile>,
}

impl Runtime {
    fn start_runtime(&mut self) {
        // --- event-driven wake ---------------------------------------------
        // Create/open the named wake events before spawning the tray/hotkey
        // threads and the engine worker so no signal can be missed. The main
        // wake is installed process-wide: tray/hotkey threads signal it after
        // enqueueing their channel events, and the UI child opens the same
        // named event for its save/reset/quit signals.
        let main_wake = platform::WakeEvent::open_or_create(&config::main_wake_event_name(
            &self.paths.config_dir,
        ));
        match &main_wake {
            Some(event) => {
                platform::set_main_wake(Some(event.clone()));
                self.main_wake = Some(event.clone());
            }
            None => {
                platform::set_main_wake(None);
                self.paths.log(
                    "main wake event unavailable; runtime loop relies on timed waits (300/1000 ms)",
                );
            }
        }
        let ui_wake = platform::WakeEvent::open_or_create(&config::ui_wake_event_name(
            &self.paths.config_dir,
        ));
        if ui_wake.is_none() {
            self.paths
                .log("ui wake event unavailable; UI child relies on its 1 s idle file poll");
        }
        self.ui_wake = ui_wake;

        let settings = self.shared.settings();
        let (wheel_tx, wheel_rx) = mpsc::channel::<EngineMsg>();
        // Shared idle-gate wake event: the engine signals it on each wheel;
        // the pacer blocks on it while no motion is active instead of calling
        // DwmFlush continuously from the background.
        let wake = platform::PacerWake::new();
        if wake.is_none() {
            self.paths
                .log("pacer wake event unavailable; idle gate falls back to 25 ms active polling");
        }
        self.wake = wake.clone();
        self.engine_thread = Some(spawn_engine_worker(
            self.shared.clone(),
            wheel_rx,
            self.active.clone(),
            wake,
        ));
        self.wheel_tx = Some(wheel_tx.clone());

        // --- mouse hook ----------------------------------------------------
        self.install_hook("startup");

        // --- pacer ---------------------------------------------------------
        self.start_pacer(settings.compositor_pacing);

        // --- global hotkey -------------------------------------------------
        let (hotkey, hotkey_rx) = platform::spawn_hotkey();
        self.hotkey = Some(hotkey);
        self.hotkey_rx = Some(hotkey_rx);
        self.apply_hotkey(&settings);

        // --- tray icon -----------------------------------------------------
        let tooltip = tray_tooltip(&settings);
        let icon: &'static [u8] = include_bytes!("../../../assets/icons/icon-32.rgba");
        let instance = config::tray_instance_key(&self.paths.config_dir);
        match platform::spawn_tray_with_cookie_and_instance(
            icon.to_vec(),
            32,
            &tooltip,
            self.cookie,
            &instance,
        ) {
            Ok((tray, tray_rx)) => {
                self.tray = Some(tray);
                self.tray_rx = Some(tray_rx);
            }
            Err(err) => {
                self.paths.log(&format!("tray icon failed: {err}"));
            }
        }
    }

    pub(super) fn cleanup(&mut self) {
        self.paths.log("shutdown: stopping runtime");
        // Stop the wake path first: no tray/hotkey/UI signal can wake a loop
        // that is no longer running, and any signal after this is a no-op.
        platform::set_main_wake(None);
        self.main_wake = None;
        self.ui_wake = None;
        if let Some(hook) = self.hook.take() {
            hook.stop();
        }
        if let Some(pacer) = self.pacer.take() {
            pacer.stop();
        }
        if let Some(hotkey) = self.hotkey.take() {
            hotkey.stop();
        }
        if let Some(tray) = self.tray.take() {
            tray.stop();
        }
        if let Some(tx) = self.wheel_tx.take() {
            let _ = tx.send(EngineMsg::Stop);
        }
        if let Some(handle) = self.engine_thread.take() {
            let _ = handle.join();
        }
        if let Some(mut child) = self.ui_child.take() {
            let _ = child.kill();
            let _ = child.wait();
            self.ui_child_pid.store(0, Ordering::Release);
            self.paths.log("ui child terminated");
        }
        self.clear_runtime_snapshot();
        // Flush a pending runtime-owned `enabled` toggle by merging it onto the
        // latest disk settings (UI edits are never overwritten by the runtime).
        if let Some(desired) = self.pending_enabled.take() {
            match config::update_settings(&self.paths, &self.shared.settings(), |s| {
                s.enabled = desired;
            }) {
                Ok(SettingsSaveOutcome::Saved { .. }) => {
                    self.paths.log("shutdown: pending toggle flushed")
                }
                Ok(SettingsSaveOutcome::WriteLocked { .. }) => self
                    .paths
                    .log("shutdown: pending toggle skipped (write-locked)"),
                Err(err) => self
                    .paths
                    .log(&format!("shutdown: final toggle save failed: {err}")),
            }
        }
        // Apply a pending stats reset before persisting the final snapshot.
        self.poll_stats_reset_request();
        self.save_stats();
        config::remove_runtime_cookie(&self.paths);
        self.paths.log("shutdown complete");
        // Persist the shutdown lines ("shutdown: stopping runtime", "shutdown
        // complete", pending toggle/stats messages) through the async batch
        // logger before the runtime process exits.
        config::flush_log();
    }
}

fn tray_tooltip(settings: &smoothscroll_core::settings::AppSettings) -> String {
    if settings.show_tray_icon_state {
        if settings.enabled {
            "SmoothScroll · ON".to_owned()
        } else {
            "SmoothScroll · OFF".to_owned()
        }
    } else {
        "SmoothScroll".to_owned()
    }
}

/// Signal the running runtime to open settings using the per-launch cookie and
/// instance class from `runtime-cookie`.
fn signal_existing_runtime(paths: &AppPaths) {
    let instance = config::tray_instance_key(&paths.config_dir);
    if let Some(cookie) = config::read_runtime_cookie(paths) {
        let _ = platform::signal_existing_instance_with_cookie_and_instance(cookie, &instance);
    }
}
