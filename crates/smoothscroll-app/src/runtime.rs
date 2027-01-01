//! Long-lived tray runtime: owns the Win32 mouse hook, engine worker, pacer,
//! tray icon, global hotkey and settings persistence. The eframe UI runs on a
//! separate, on-demand thread (see `ui::run`) so background memory stays low
//! while only the tray is active.
//!
//! Split by concern: [`wake`] (event-driven loop timeout/wait), [`main_loop`]
//! (event intake and periodic checks), [`health`] (hook/session health,
//! display, foreground), [`hook`] (hook install + callback), [`pacer`] (pacer
//! lifecycle), [`snapshot`] (`ui-runtime.json` publish/apply), [`settings`]
//! (settings reload, toggle save/retry, hotkey/tooltip) and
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
use crate::engine_worker::{bind_engine_channel, spawn_engine_worker, EngineMsg, EngineTickSink};
use crate::shared::{RuntimeFile, SecondInstanceRequest, Shared, UiLaunchOptions};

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
    /// Print CLI usage and exit without touching the config dir.
    pub help: bool,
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
    /// Internal: file name of the runtime's parent-liveness lock sentinel
    /// (`runtime-parent-<cookie>.lock`) when the runtime holds it; the UI child
    /// watchdog uses the lock instead of the reused-PID-prone PID check.
    pub parent_lock: Option<String>,
    /// Internal: file name of the per-cookie UI-closing marker
    /// (`ui-closing-<cookie>.marker`) the UI child watchdog checks so a
    /// graceful close still happens when the parent-liveness lock is missing.
    pub ui_closing: Option<String>,
    pub cursor: (i32, i32),
    pub work: (i32, i32, i32, i32),
    pub dpi: u32,
}

const OWN_MARKER: usize = platform::WHEEL_MARKER;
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
/// The 300 ms file poll is the fallback for a UI child save when the event is
/// unavailable; while a UI child is alive the loop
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
/// Main-loop wait bounds (see [`wake::next_loop_wait_ms`]): max 300 ms while a UI
/// child is alive (file poll / snapshot / child reap fallbacks), max 1000 ms
/// tray-only, always at least 1 ms so an overdue deadline never busy-spins.
const UI_LOOP_MAX_WAIT_MS: u32 = 300;
const IDLE_LOOP_MAX_WAIT_MS: u32 = 1000;
const MIN_LOOP_WAIT_MS: u32 = 1;
const MAX_LOOP_WAIT_MS: u32 = 1000;
/// Cooldown between tray-icon (re)install attempts when `NIM_ADD` failed
/// (e.g. Explorer/taskbar not ready yet at logon).
const TRAY_RETRY_INTERVAL: Duration = Duration::from_secs(5);
/// Cooldown between pacer restart attempts when the pacer thread failed to
/// start (or is no longer running), checked on the health tick.
const PACER_RETRY_INTERVAL: Duration = Duration::from_secs(5);
/// Failed hotkey registration retry backoff: 5 s, 10 s, 20 s, 40 s, capped at
/// 60 s; retried on the health tick (and immediately on any settings reload).
const HOTKEY_RETRY_MIN: Duration = Duration::from_secs(5);
const HOTKEY_RETRY_MAX: Duration = Duration::from_secs(60);
/// Orphan atomic-write temp files (`.*.tmp-*`) and unheld parent-liveness lock
/// sentinels older than this are swept from the config dir at runtime startup.
const STALE_TMP_MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);
/// A second-launch request (`second-instance.json`) older than this is stale
/// (its runtime quit/crashed before consuming it) and is discarded rather than
/// opening the UI on a later startup. Fresh requests are consumed on the next
/// main-loop iteration (≤1 s), so 10 s leaves ample margin without letting a
/// leftover file from a previous session pop the window unexpectedly.
const SECOND_INSTANCE_REQUEST_MAX_AGE: Duration = Duration::from_secs(10);
/// Timeout for acquiring the runtime's parent-liveness lock sentinel.
const PARENT_LOCK_ACQUIRE_TIMEOUT: Duration = Duration::from_millis(500);
/// Bounded shutdown-cleanup step budgets (ms). `SHUTDOWN_WAIT_MAX` is the sum
/// of every bounded cleanup step plus a margin, so a second launch that sees
/// the `shutting-down` marker waits long enough for a *slow but bounded* old
/// runtime to release the single-instance mutex and then starts its own runtime
/// instead of forwarding a request into a dying instance (audit R-2/R-7).
///
/// * pacer stop: platform `STOP_JOIN_TIMEOUT_MS` (2 s; detach if DWM stalls);
/// * tray stop: platform `TRAY_STOP_TIMEOUT` (1.5 s; detach if a shell call
///   stalls);
/// * pending runtime toggle flush: `CLEANUP_TOGGLE_SAVE_TIMEOUT` (1 s lock
///   wait; fsync + rename retries fall into the margin);
/// * graceful UI child close: `UI_GRACEFUL_CLOSE_WAIT` (the released parent
///   lock makes the child watchdog flush+close; forced kill only after this);
/// * final log flush: config `LOG_FLUSH_TIMEOUT` (1.5 s);
/// * margin for settings fsync / rename retries (0/10/30/80 ms) and control
///   file writes.
///
/// `hook.stop()` / `hotkey.stop()` / engine `join()` have no platform timeout;
/// a truly stuck callback is the known hook-join limitation (see §10.2 of the
/// previous audit). Those are the only cleanup steps not covered by this sum.
const PACER_STOP_BOUND_MS: u64 = 2_000;
const TRAY_STOP_BOUND_MS: u64 = 1_500;
const CLEANUP_TOGGLE_SAVE_TIMEOUT_MS: u64 = 1_000;
const UI_GRACEFUL_CLOSE_WAIT_MS: u64 = 5_000;
const LOG_FLUSH_BOUND_MS: u64 = 1_500;
const SHUTDOWN_WAIT_MARGIN_MS: u64 = 1_000;
const SHUTDOWN_WAIT_MAX_MS: u64 = PACER_STOP_BOUND_MS
    + TRAY_STOP_BOUND_MS
    + CLEANUP_TOGGLE_SAVE_TIMEOUT_MS
    + UI_GRACEFUL_CLOSE_WAIT_MS
    + LOG_FLUSH_BOUND_MS
    + SHUTDOWN_WAIT_MARGIN_MS;
/// Maximum time a second launch waits for a runtime that is in shutdown
/// cleanup (its `shutting-down` marker is present) to release the
/// single-instance mutex before falling back to forwarding a request to it
/// (audit P2-8). Sized from the bounded cleanup step budgets above (12 s);
/// previously a hand-written 6 s missed pacer+tray+graceful-UI+flush
/// combinations and swallowed second launches during slow shutdowns (R-2).
const SHUTDOWN_WAIT_MAX: Duration = Duration::from_millis(SHUTDOWN_WAIT_MAX_MS);
/// Bounded lock wait for the shutdown-time pending `enabled` toggle flush.
/// The normal 5 s default is longer than the whole shutdown budget; a toggle
/// that cannot be flushed in this window is left to the next launch/retry.
const CLEANUP_TOGGLE_SAVE_TIMEOUT: Duration = Duration::from_millis(CLEANUP_TOGGLE_SAVE_TIMEOUT_MS);
/// Maximum cleanup wait for a live UI child to close itself after the
/// parent-liveness lock is released (its watchdog flushes + closes); only a
/// child still alive after this bound is killed (audit R-7).
const UI_GRACEFUL_CLOSE_WAIT: Duration = Duration::from_millis(UI_GRACEFUL_CLOSE_WAIT_MS);
/// Poll interval of the cleanup graceful-close wait.
const UI_CLOSE_POLL_INTERVAL: Duration = Duration::from_millis(25);
/// Session-resume refresh coalescing window (PS-6): a `SystemResume` event
/// arriving within this window of the previous hook/pacer refresh is merged
/// into that refresh instead of restarting hook+pacer again.
const RESUME_REFRESH_COALESCE: Duration = Duration::from_secs(2);
/// Rate limit for logging repeated engine-worker (re)spawn failures from the
/// health tick (the tick retries every second; log at most once per interval).
const ENGINE_RESPAWN_LOG_INTERVAL: Duration = Duration::from_secs(30);
/// Poll interval of the shutdown wait loop.
const SHUTDOWN_WAIT_STEP: Duration = Duration::from_millis(40);
/// Brief settle wait when a second launch fails to acquire the instance mutex
/// but does not see the shutdown marker yet: a runtime that has just decided to
/// quit writes the marker as the first action of `cleanup`, a fraction of a
/// millisecond after it stops polling. Waiting this long before choosing the
/// forwarding path closes that small race without noticeably delaying a normal
/// second launch.
const SHUTDOWN_MARKER_SETTLE: Duration = Duration::from_millis(15);
/// Second-launch forwarding handshake (audit R-3): after writing
/// `second-instance.json`, poll briefly for the live runtime to claim it
/// (file gone, no shutdown marker). If the holder enters shutdown cleanup
/// (marker appears) or releases the mutex, withdraw our own request and retry
/// acquiring/starting so the request is never swallowed by old cleanup. Poll
/// fast (10 ms) so a live runtime returns as soon as the request is consumed.
const SECOND_LAUNCH_ACK_MAX: Duration = Duration::from_secs(2);
const SECOND_LAUNCH_ACK_POLL: Duration = Duration::from_millis(10);
/// A worker that ran at least this long before exiting resets the consecutive
/// unexpected-exit crash-loop counter.
const ENGINE_STABLE_RUNTIME: Duration = Duration::from_secs(60);

pub fn run(args: Args) -> i32 {
    // An explicit but empty `--config-dir` (or a trailing `--config-dir` with
    // no value) must not silently fall back to the production config dir,
    // which would also re-enable autostart reconciliation.
    if empty_config_dir_requested(&args) {
        eprintln!("SmoothScroll: --config-dir requires a non-empty path");
        return 2;
    }
    if let Some(dir) = args.config_dir.as_deref() {
        if config::is_drive_relative_config_dir(dir) {
            eprintln!(
                "SmoothScroll: --config-dir must be an absolute path, not drive-relative: {dir}"
            );
            return 2;
        }
    }
    // A relative path depends on the process cwd: a second launch from another
    // working directory would resolve a different config dir/instance and the
    // help text promises an absolute path. Reject it explicitly; UNC
    // (`\\server\share\...`) and `\\?\` paths are absolute and stay allowed.
    if relative_config_dir_requested(&args) {
        eprintln!(
            "SmoothScroll: --config-dir must be an absolute path: {}",
            args.config_dir.as_deref().unwrap_or("")
        );
        return 2;
    }
    if args.ui_child {
        return run_ui_child(args);
    }
    if args.ui_only {
        return run_ui_only(args);
    }
    let paths = AppPaths::resolve(args.config_dir.as_deref());
    if let Err(err) = paths.ensure_dirs() {
        // In a windowless release build eprintln goes nowhere: also append the
        // failure to `%TEMP%\SmoothScroll-startup-error.log` (std only) so an
        // unusable config dir (`--config-dir` pointing at a file, unwritable
        // `%APPDATA%`, read-only media, permissions) is diagnosable.
        config::report_startup_error(&paths, &format!("cannot create config directory: {err}"));
        return 1;
    }
    // Sweep orphan atomic-write temp files (and unheld parent-lock sentinels)
    // left by a crash/kill in our own config dir.
    let swept = config::sweep_stale_runtime_files(
        &paths.config_dir,
        std::time::SystemTime::now(),
        STALE_TMP_MAX_AGE,
    );
    if !swept.is_empty() {
        paths.log(&format!(
            "config: swept {} stale runtime file(s)",
            swept.len()
        ));
    }
    // Single instance: a second normal launch asks the running tray runtime
    // to open settings, then exits. UI children use `--ui-child` and bypass
    // this mutex. The default config dir keeps the historical mutex name; a
    // custom `--config-dir` (scratch/portable run) gets its own mutex keyed by
    // the config dir, so it can run alongside the installed app and activate
    // its own tray host instead of silently exiting.
    let mut _instance_guard = None;
    let mut owns_instance_mutex = false;
    if !args.no_single_instance {
        loop {
            match acquire_single_instance_or_wait(&paths) {
                SingleInstanceGuard::Acquired(instance) => {
                    _instance_guard = Some(instance);
                    owns_instance_mutex = true;
                    break;
                }
                SingleInstanceGuard::Forward => match signal_existing_runtime(&paths, &args) {
                    SecondLaunchOutcome::Forwarded => return 0,
                    // The old runtime shut down / released the mutex while we
                    // were forwarding: withdraw our request and retry as a
                    // fresh runtime so the launch is never lost.
                    SecondLaunchOutcome::RetryAcquire => continue,
                },
                SingleInstanceGuard::Unavailable(err) => {
                    // A mutex-creation failure is NOT evidence that another
                    // instance is running: never write `second-instance.json` (a
                    // live runtime could consume it, or it would go stale). Log the
                    // condition to the config log and the startup-error fallback,
                    // then start without duplicate-instance protection rather than
                    // failing to start at all (audit P3 single-instance tri-state).
                    let msg = format!(
                        "single-instance guard unavailable ({err}); starting without duplicate-instance protection"
                    );
                    paths.log(&msg);
                    config::report_startup_error(&paths, &msg);
                    break;
                }
            }
        }
    }
    // Any `shutting-down` marker seen now is stale ONLY when this launch
    // actually acquired the single-instance mutex: `--no-single-instance`
    // launches and `StartWithoutGuard` launches do not own the instance and
    // must not delete a live runtime's marker (audit P2-8 ownership).
    if owns_instance_mutex {
        config::remove_shutting_down_marker(&paths.config_dir);
    }

    // Random per-runtime tray cookie: second instances and the UI child read
    // `runtime-cookie` to address this runtime's tray host window. Written
    // after the single-instance mutex so a second launch never overwrites it.
    let runtime_cookie = config::generate_runtime_cookie();
    match config::write_runtime_cookie_replacing_stale(&paths, runtime_cookie) {
        Ok(()) => {}
        Err(err) => paths.log(&format!("runtime cookie: write failed: {err}")),
    }
    // Parent-liveness lock held for the whole runtime lifetime: the UI child's
    // watchdog detects a hard-killed runtime by acquiring this sentinel instead
    // of trusting a (reusable) PID. Only the file name is passed to the child.
    let parent_lock_name = config::parent_runtime_lock_name(runtime_cookie);
    let parent_lock = match platform::acquire_file_lock(
        &paths.config_dir.join(&parent_lock_name),
        PARENT_LOCK_ACQUIRE_TIMEOUT,
    ) {
        Some(lock) => Some(lock),
        None => {
            // `acquire_file_lock` may have created the sentinel before its
            // lock attempt failed: remove our per-launch file so a failed
            // lock does not leave a stray `runtime-parent-*.lock` behind.
            let _ = std::fs::remove_file(paths.config_dir.join(&parent_lock_name));
            paths.log(
                "parent liveness lock unavailable; UI child watchdog falls back to the PID check",
            );
            None
        }
    };
    let parent_lock_file = parent_lock.as_ref().map(|_| parent_lock_name);
    // Clean up the parent-liveness sentinel (and this launch's cookie) if a
    // panic unwinds the pre-runtime setup below before the normal catch_unwind
    // guard around `start_runtime`/`main_loop` is installed.
    let mut startup_guard = StartupFilesGuard::new(
        &paths,
        runtime_cookie,
        parent_lock_file.clone(),
        parent_lock,
    );
    // A snapshot/request left by a previous session is stale; the runtime
    // rewrites ui-runtime only while a UI child is alive and ui-request only
    // when forwarding to a live child.
    let _ = std::fs::remove_file(paths.config_dir.join("ui-runtime.json"));
    let _ = std::fs::remove_file(paths.config_dir.join("ui-request.json"));
    // One-shot UI fallback quit marker: a stale file from a previous session
    // must never quit the new runtime.
    let _ = std::fs::remove_file(paths.config_dir.join("quit-request"));
    // Leftover claimed-request copies from a crashed child/runtime: one-shot
    // request files are atomically renamed to a processing name while read.
    if let Ok(entries) = std::fs::read_dir(&paths.config_dir) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            let Some(name) = name.to_str() else {
                continue;
            };
            if name.starts_with("ui-request.json.processing-")
                || name.starts_with("second-instance.json.processing-")
            {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }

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
        match autostart_action(
            loaded.write_lock.is_some(),
            want_autostart,
            targets_self,
            has_entry,
        ) {
            AutostartAction::SkipWriteLocked => paths.log(
                "autostart: skipped HKCU Run reconciliation (settings write-locked or unreadable)",
            ),
            AutostartAction::Enable => match platform::set_autostart(true) {
                Ok(()) => paths.log("autostart: enabled HKCU Run -> current exe"),
                Err(err) => paths.log(&format!("autostart: enable failed: {err}")),
            },
            AutostartAction::Disable => match platform::set_autostart(false) {
                Ok(()) => paths.log("autostart: removed stale HKCU Run entry"),
                Err(err) => paths.log(&format!("autostart: disable failed: {err}")),
            },
            AutostartAction::Noop => {}
        }
    }

    let routing = Arc::new(RwLock::new(Arc::new(RoutingSnapshot::from_settings(
        loaded.settings.clone(),
    ))));
    // Reuse the reduce-motion sample taken when `Shared` was created (or set
    // by the UI child/preview) instead of querying the OS a second time.
    let os_reduce = Arc::new(AtomicBool::new(shared.lock().os_reduce_motion));
    let active = Arc::new(AtomicBool::new(false));
    // UI child PID shared with the mouse-hook callback and foreground polling:
    // the on-demand UI is a separate process with the same exe name, so its PID
    // must be treated as "own window" just like the runtime's own PID.
    let ui_child_pid = Arc::new(AtomicU32::new(0));
    // Signature of the exact bytes `load_shared` read (audit R-4): never
    // re-hash the file after the load, which could cache a newer concurrent
    // save's signature while the in-memory settings remain the older snapshot
    // (the poll would then skip that change forever). Migration/legacy rewrites
    // after the read make the next poll reload once harmlessly.
    let settings_sig = loaded.signature;
    let parent_lock = startup_guard.take_parent_lock();

    let mut runtime = Runtime {
        args: args.clone(),
        paths,
        shared: shared.clone(),
        pending_launch: second_instance_options(&args),
        tick_sink: EngineTickSink::default(),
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
        parent_lock,
        parent_lock_file,
        ui_child: None,
        ui_child_pid,
        dirty: false,
        pending_enabled: None,
        save_failures: 0,
        dirty_since: None,
        hotkey_applied: None,
        hotkey_retry_at: None,
        hotkey_failures: 0,
        pacer_refresh_hz: 0,
        pacer_last_retry: Instant::now(),
        last_health_check: Instant::now(),
        last_hook_event_count: platform::hook_event_count(),
        last_cursor_pos: platform::cursor_position(),
        raw_hook_liveness: health::RawHookTracker::new(
            platform::raw_mouse_activity_count(),
            platform::hook_event_count(),
        ),
        hook_liveness_paused_prev: false,
        last_slow_hook_count: platform::hook_slow_callback_count(),
        last_hook_max_callback_ms: platform::hook_max_callback_ms(),
        hook_stall_checks: 0,
        hook_last_reinstall: now_minus(HOOK_REINSTALL_COOLDOWN),
        hook_last_install: now_minus(HOOK_MISSING_RETRY),
        session_locked: false,
        last_display_check: Instant::now(),
        last_foreground_poll: now_minus(Duration::from_secs(10)),
        last_foreground_hwnd: 0,
        last_foreground_resolve: now_minus(FOREGROUND_CACHE_TTL),
        foreground_locked: false,
        foreground_elevated: false,
        foreground_app: None,
        settings_sig,
        tray_last_retry: Instant::now(),
        last_file_poll: Instant::now(),
        last_runtime_write: now_minus(Duration::from_secs(10)),
        last_runtime_file: None,
        last_hook_pacer_refresh: now_minus(Duration::from_secs(10)),
        last_display_change_state: None,
        last_engine_spawn_failure_log: None,
        last_snapshot_write_failure_log: None,
        last_second_instance_poll: None,
        engine_exit_count: 0,
        last_engine_exit_log: None,
        engine_started_at: now_minus(ENGINE_STABLE_RUNTIME),
    };
    startup_guard.disarm();

    // Catch a panic in startup or the main loop (audit R-5): run the minimal
    // panic cleanup (log, shutdown marker, cookie/snapshot, parent lock so an
    // open UI child closes) and exit non-zero without unwinding `Runtime`
    // (its Drop impls join hook/hotkey/pacer/engine threads without timeouts).
    let loop_result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        runtime.start_runtime();
        runtime.main_loop()
    }));
    match loop_result {
        Ok(code) => code,
        Err(payload) => {
            let message = panic_message(payload.as_ref());
            runtime.emergency_cleanup_after_panic(&message);
            std::process::exit(1);
        }
    }
}

fn load_shared(paths: &AppPaths, args: &Args) -> (Arc<Shared>, config::LoadedSettings) {
    // `--ui-only` is a read-only preview: never persist migration or corrupt
    // backups into the config dir it is inspecting.
    let read_only = args.ui_only && !args.ui_child;
    let loaded = if read_only {
        config::load_settings_read_only(&paths.settings, paths)
    } else {
        config::load_settings(&paths.settings, paths)
    };
    if !args.ui_only && !args.ui_child {
        let cleanup = config::drop_legacy_persisted_keys(paths, &loaded);
        if cleanup.changed() {
            paths.log(&format!("config: {}", cleanup.summary()));
        }
    }
    let shared = Shared::new(
        loaded.settings.clone(),
        loaded.write_lock.clone(),
        paths.config_dir.clone(),
        paths.log_file.clone(),
    );
    {
        let mut inner = shared.lock();
        // Launch/navigation flags are only meaningful in the processes that
        // actually run the UI: the on-demand UI child and the `--ui-only`
        // preview (their CLI args are the per-spawn options). The resident
        // runtime keeps its own CLI options as one-shot request data in
        // `Runtime::pending_launch`, consumed by the first `open_ui_with`, so
        // they can never stick to later tray opens (audit P2-7).
        if args.ui_child || args.ui_only {
            inner.topmost = args.topmost;
            inner.no_auto_close = args.no_auto_close;
            inner.initial_scroll = args.scroll;
            if let Some(tab) = &args.tab {
                inner.active_tab = crate::shared::Tab::parse(tab);
            }
        }
        // Preview (`--ui-only`) never persists settings, so it must not touch
        // the registry either; the real runtime/UI child may reconcile only
        // for the default config directory.
        inner.autostart_allowed = !args.ui_only && !config::is_custom_config_dir(&paths.config_dir);
    }
    (shared, loaded)
}

/// Hot-path routing snapshot: the settings plus the precomputed routing index
/// built from exactly those settings. Published together so they can never
/// disagree; hook callbacks clone the `Arc` under a short read lock and resolve
/// with `resolve_route_indexed` instead of re-scanning profile/app lists on
/// every physical wheel (audit F4).
pub(crate) struct RoutingSnapshot {
    pub(crate) settings: smoothscroll_core::settings::AppSettings,
    pub(crate) index: smoothscroll_core::routing::RoutingIndex,
}

impl RoutingSnapshot {
    pub(crate) fn from_settings(settings: smoothscroll_core::settings::AppSettings) -> Self {
        let index = smoothscroll_core::routing::RoutingIndex::from_settings(&settings);
        Self { settings, index }
    }
}

struct Runtime {
    args: Args,
    paths: AppPaths,
    shared: Arc<Shared>,
    /// One-shot launch options from this process's own CLI (`--tab`,
    /// `--scroll`, `--topmost`, `--no-auto-close`). Consumed by the first UI
    /// open (`open_ui_with`) so startup flags never stick to later tray opens
    /// (audit P2-7).
    pending_launch: UiLaunchOptions,
    /// Shared, rebindable handle to the engine worker's tick channel; the pacer
    /// holds a clone so an engine-worker restart can redirect ticks without
    /// restarting the pacer (audit P1-1).
    tick_sink: EngineTickSink,
    /// Hot-path routing snapshot read by the mouse-hook callback: the inner
    /// `Arc<RoutingSnapshot>` (settings + precomputed routing index) is replaced
    /// by pointer swap under a short write lock, so hook callbacks only clone a
    /// pointer under a read lock.
    routing: Arc<RwLock<Arc<RoutingSnapshot>>>,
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
    /// Exclusive parent-liveness lock sentinel held while this runtime runs
    /// (dropped/released in `cleanup`). The UI child watchdog watches the same
    /// file so PID reuse cannot keep an orphaned child alive.
    parent_lock: Option<platform::FileLock>,
    /// File name of the lock sentinel (`runtime-parent-<cookie>.lock`) passed
    /// to UI children as `--parent-lock`; `None` when the lock is unavailable.
    parent_lock_file: Option<String>,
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
    /// Next health-tick retry for a failed hotkey registration (`None` when
    /// the desired hotkey is applied or no retry is scheduled).
    hotkey_retry_at: Option<Instant>,
    /// Consecutive failed hotkey registration attempts (drives retry backoff).
    hotkey_failures: u32,
    pacer_refresh_hz: u32,
    /// Last pacer start/retry attempt (cooldown for health-tick retries).
    pacer_last_retry: Instant,
    last_health_check: Instant,
    last_hook_event_count: u64,
    last_cursor_pos: (i32, i32),
    /// Physical Raw Input vs low-level hook callback liveness tracker; a
    /// silently removed hook is detected from real mouse activity (no
    /// synthetic wheel/move probe is injected, so apps and the Windows idle
    /// timer are never touched while idle).
    raw_hook_liveness: health::RawHookTracker,
    /// True when the previous health tick skipped liveness checks (elevated or
    /// unresolved foreground). The first unblocked tick only re-baselines the
    /// tracker instead of treating boundary raw input as a dead hook.
    hook_liveness_paused_prev: bool,
    last_slow_hook_count: u64,
    last_hook_max_callback_ms: u32,
    hook_stall_checks: u8,
    hook_last_reinstall: Instant,
    hook_last_install: Instant,
    session_locked: bool,
    last_display_check: Instant,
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
    /// Content signature (FNV-1a) of the settings file last loaded/applied.
    /// Content-based rather than mtime-based so coarse-timestamp filesystems
    /// and same-tick rewrites are still detected (see `config::file_signature`).
    settings_sig: Option<u64>,
    /// Last attempt to install the tray icon (startup and retry cooldown).
    tray_last_retry: Instant,
    last_file_poll: Instant,
    last_runtime_write: Instant,
    last_runtime_file: Option<RuntimeFile>,
    /// When `refresh_hook_and_pacer` last ran (unlock / resume hook+pacer
    /// refresh). Used to coalesce a `SystemResume` arriving right after an
    /// unlock/tick refresh into the same refresh (PS-6).
    last_hook_pacer_refresh: Instant,
    /// `(pacer refresh Hz, monitor topology signature)` last observed while
    /// handling `WM_DISPLAYCHANGE`; the next display-change event only
    /// restarts the pacer when the refresh rate or the topology actually
    /// changed (PS-6). `None` until the first display-change event (or after
    /// another path restarted the pacer, so the next event re-evaluates).
    last_display_change_state: Option<pacer::DisplayRefreshState>,
    /// Last time an engine-worker (re)spawn failure was logged (rate limit).
    last_engine_spawn_failure_log: Option<Instant>,
    /// Last time a `ui-runtime.json` serialize/write failure was logged (rate
    /// limit; the next publish tick retries).
    last_snapshot_write_failure_log: Option<Instant>,
    /// Wall-clock time of the last main-loop second-instance poll. Cleanup may
    /// delete a pending request only when it predates both the shutting-down
    /// marker and this poll (requests written after the last poll are kept for
    /// the next runtime / withdrawing second launch).
    last_second_instance_poll: Option<SystemTime>,
    /// Consecutive unexpected engine-worker exits (crash-loop tracking).
    engine_exit_count: u32,
    /// Last time an unexpected engine-worker exit was logged (rate limit).
    last_engine_exit_log: Option<Instant>,
    /// When the current engine worker was spawned (long stable runs reset the
    /// consecutive-crash counter on the next exit).
    engine_started_at: Instant,
}

impl Runtime {
    fn start_runtime(&mut self) {
        // --- event-driven wake ---------------------------------------------
        // Create/open the named wake events before spawning the tray/hotkey
        // threads and the engine worker so no signal can be missed. The main
        // wake is installed process-wide: tray/hotkey threads signal it after
        // enqueueing their channel events, and the UI child opens the same
        // named event for its save/reset/quit signals.
        let main_wake = wake::open_wake_or_log(
            &config::main_wake_event_name(&self.paths.config_dir, self.cookie),
            &self.paths,
            "main",
            "runtime loop relies on timed waits (300/1000 ms)",
        );
        match &main_wake {
            Some(event) => {
                platform::set_main_wake(Some(event.clone()));
                self.main_wake = Some(event.clone());
            }
            None => platform::set_main_wake(None),
        }
        let ui_wake = wake::open_wake_or_log(
            &config::ui_wake_event_name(&self.paths.config_dir, self.cookie),
            &self.paths,
            "ui",
            "UI child relies on its 1 s idle file poll",
        );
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
        // Hook and pacer must address the same engine channel; the pacer's
        // closure clones `tick_sink` in `start_pacer` so a later engine-worker
        // restart can rebind both without restarting the pacer (audit P1-1).
        // Spawn the worker BEFORE binding: a failed spawn must never leave the
        // hook/pacer bound to a channel with no receiver. The health tick
        // retries starting the engine (and starts the pacer/hook once it is
        // bound) instead of the runtime panicking or staying permanently dead
        // (audit R-5).
        match spawn_engine_worker(self.shared.clone(), wheel_rx, self.active.clone(), wake) {
            Ok(handle) => {
                self.engine_thread = Some(handle);
                self.engine_started_at = Instant::now();
                bind_engine_channel(&mut self.wheel_tx, &self.tick_sink, wheel_tx);
            }
            Err(err) => {
                self.paths.log(&format!(
                    "engine worker failed to start (will retry on health ticks): {err}"
                ));
                self.last_engine_spawn_failure_log = Some(Instant::now());
            }
        }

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
        // A failure here (taskbar not ready at logon, shell restart) is
        // retried from the health tick instead of leaving a tray-less runtime
        // that cannot be reached by a second launch.
        self.tray_last_retry = Instant::now();
        let _ = self.try_spawn_tray();
    }

    /// Install the tray icon for the current cookie/instance with the current
    /// tooltip. Returns true when the icon was added; on failure the caller
    /// retries after [`TRAY_RETRY_INTERVAL`].
    fn try_spawn_tray(&mut self) -> bool {
        let tooltip = tray_tooltip(&self.shared.settings());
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
                true
            }
            Err(err) => {
                self.paths.log(&format!("tray icon failed: {err}"));
                false
            }
        }
    }

    pub(super) fn cleanup(&mut self) {
        // Ownership must be decided BEFORE writing the shutting-down marker: a
        // newer runtime may already own `runtime-cookie` (e.g. a
        // `--no-single-instance` launch or direct restart), and our cleanup
        // must neither advertise its shutdown nor delete its control files
        // (audit P2-8 ownership).
        let still_owner =
            config::read_runtime_cookie(&self.paths).is_none_or(|cookie| cookie == self.cookie);
        // Announce shutdown cleanup before doing anything else: a second launch
        // that fails to acquire the single-instance mutex sees this marker and
        // waits (bounded) for the mutex instead of writing a request into a
        // runtime that has stopped polling (audit P2-8). The marker is NOT
        // removed here: it must outlive the mutex release at the end of `run`,
        // and the next runtime removes it after acquiring the mutex.
        // Marker mtime bounds which pending second-launch request belongs to
        // this dying runtime: only requests proven to predate both the marker
        // and our last poll are cleared (audit R-3).
        let marker_mtime = if still_owner {
            match config::write_shutting_down_marker(&self.paths.config_dir, self.cookie) {
                Ok(()) => {
                    std::fs::metadata(config::shutting_down_marker_path(&self.paths.config_dir))
                        .and_then(|meta| meta.modified())
                        .ok()
                }
                Err(err) => {
                    self.paths.log(&format!(
                        "shutdown: could not write shutting-down marker: {err}"
                    ));
                    None
                }
            }
        } else {
            None
        };
        // Per-cookie UI-closing marker: lets the UI child watchdog start its
        // graceful close/save path even when the parent-liveness lock was
        // unavailable (the watchdog could not see our process exit in time
        // otherwise; audit R-7). Written before the parent lock is released.
        let closing_marker_name = config::ui_closing_marker_name(self.cookie);
        if self.ui_child.is_some() {
            if let Err(err) = config::write_ui_closing_marker(&self.paths.config_dir, self.cookie) {
                self.paths.log(&format!(
                    "shutdown: could not write UI closing marker {closing_marker_name}: {err}"
                ));
            }
        }
        self.paths.log("shutdown: stopping runtime");
        // Stop the wake path first: no tray/hotkey/UI signal can wake a loop
        // that is no longer running, and any signal after this is a no-op.
        platform::set_main_wake(None);
        self.main_wake = None;
        self.ui_wake = None;
        // Release the parent-liveness sentinel BEFORE the remaining stops: a
        // live UI child's watchdog treats the released lock as "parent gone"
        // and starts its normal close/save/exit path in parallel with our
        // hook/pacer/tray teardown, so cleanup can wait for it gracefully
        // instead of killing it immediately (audit R-7). The sentinel file is
        // removed only after the child is gone (a still-probing watchdog would
        // recreate it otherwise).
        if let Some(lock) = self.parent_lock.take() {
            drop(lock);
        }
        if let Some(hook) = self.hook.take() {
            hook.stop();
        }
        if let Some(pacer) = self.pacer.take() {
            pacer.stop();
        }
        // No further pacing ticks once the pacer is stopped (also stops a pacer
        // thread that was detached because it was stuck in DwmFlush).
        self.tick_sink.clear();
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
        // Graceful UI child close (audit R-7): the released parent lock (and
        // the per-cookie UI-closing marker) make the child watchdog flush
        // pending edits and close its window. Wait a bounded time for it to
        // exit even when the parent-liveness lock was unavailable; only
        // kill/reap if it is still alive after `UI_GRACEFUL_CLOSE_WAIT`. This
        // wait is part of the bounded cleanup budget behind SHUTDOWN_WAIT_MAX.
        if let Some(mut child) = self.ui_child.take() {
            let started = Instant::now();
            let mut exited: Option<std::process::ExitStatus> = child.try_wait().unwrap_or_default();
            if exited.is_none() {
                loop {
                    match child.try_wait() {
                        Ok(Some(status)) => {
                            exited = Some(status);
                            break;
                        }
                        Ok(None) => {
                            if started.elapsed() >= UI_GRACEFUL_CLOSE_WAIT {
                                break;
                            }
                            std::thread::sleep(UI_CLOSE_POLL_INTERVAL);
                        }
                        Err(_) => break,
                    }
                }
            }
            let pid = child.id();
            match exited {
                Some(status) if status.success() => self.paths.log(&format!(
                    "ui child exited gracefully during shutdown (pid={pid}, {status})"
                )),
                Some(status) => self.paths.log(&format!(
                    "ui child exited with failure during shutdown (pid={pid}, {status})"
                )),
                None => {
                    let _ = child.kill();
                    let _ = child.wait();
                    self.paths.log(&format!(
                        "ui child terminated (forced after {} ms graceful-close wait, pid={pid})",
                        started.elapsed().as_millis()
                    ));
                }
            }
            self.ui_child_pid.store(0, Ordering::Release);
        }
        // The child is gone: remove the parent-liveness sentinel and this
        // launch's per-cookie UI-closing marker now.
        if let Some(file) = self.parent_lock_file.take() {
            let _ = std::fs::remove_file(self.paths.config_dir.join(file));
        }
        config::remove_ui_closing_marker(&self.paths.config_dir, self.cookie);
        // Ownership: only touch shared control/state files while this launch
        // still owns `runtime-cookie`. A newer runtime may already have taken
        // over (e.g. a `--no-single-instance` launch or a direct restart); its
        // pending request, snapshot and settings must survive our cleanup.
        if still_owner {
            // Only delete a pending request we can PROVE predates both our
            // shutting-down marker and our last poll: a request written after
            // the last poll belongs to a second launch responding to our
            // shutdown (it either waits to become the next runtime or withdraws
            // it on its own handshake); deleting it would swallow that launch
            // (audit R-3). Equal/missing mtimes keep the request.
            let request = &self.paths.second_instance_request;
            let request_mtime = std::fs::metadata(request)
                .and_then(|meta| meta.modified())
                .ok();
            if cleanup_should_remove_second_instance_request(
                request_mtime,
                marker_mtime,
                self.last_second_instance_poll,
            ) {
                let _ = std::fs::remove_file(request);
            }
        }
        if still_owner {
            self.clear_runtime_snapshot();
        } else {
            self.last_runtime_file = None;
            self.paths.log(
                "shutdown: another runtime owns the config dir; leaving shared state untouched",
            );
        }
        // Flush a pending runtime-owned `enabled` toggle by merging it onto the
        // latest disk settings (UI edits are never overwritten by the runtime).
        // Skip when a newer runtime owns the config dir.
        if !still_owner {
            self.pending_enabled = None;
        } else if let Some(desired) = self.pending_enabled.take() {
            // Bounded lock wait (1 s) instead of the 5 s default: the flush must
            // fit inside the shutdown budget (audit R-2); a toggle that cannot
            // be saved in that window is retried on the next launch.
            match config::update_settings_timeout(
                &self.paths,
                &self.shared.settings(),
                |s| {
                    s.enabled = desired;
                },
                CLEANUP_TOGGLE_SAVE_TIMEOUT,
            ) {
                Ok(SettingsSaveOutcome::Saved { .. }) => {
                    self.paths.log("shutdown: pending toggle flushed")
                }
                Ok(SettingsSaveOutcome::WriteLocked { .. }) => self
                    .paths
                    .log("shutdown: pending toggle skipped (write-locked)"),
                Err(err) => self.paths.log(&format!(
                    "shutdown: final toggle save failed (bounded wait): {err}"
                )),
            }
        }
        // Leave `runtime-cookie` in place: a check-then-remove is not atomic,
        // so a concurrently starting runtime (`--no-single-instance` / direct
        // restart) could write its cookie between our check and remove and be
        // left without one. The next runtime always overwrites the cookie on
        // startup; if that startup write fails it removes the stale file.
        self.paths.log("shutdown complete");
        // Persist the shutdown lines ("shutdown: stopping runtime", "shutdown
        // complete", pending toggle messages) through the async batch logger
        // before the runtime process exits.
        config::flush_log();
    }

    /// Minimal cleanup when startup/the main loop unwinds from a panic (audit
    /// R-5): log, announce shutdown with the marker so a second launch waits
    /// for the mutex instead of forwarding into a dying process, release the
    /// parent-liveness lock so an open UI child flushes/closes itself, clear
    /// our control/snapshot files and cookie (ownership-checked), and flush the
    /// log. The caller then exits non-zero without unwinding `Runtime` (its
    /// `Drop` impls join hook/hotkey/pacer/engine threads without timeouts).
    pub(super) fn emergency_cleanup_after_panic(&mut self, message: &str) {
        self.paths.log(&format!(
            "runtime panicked in startup/main loop: {message}; running minimal panic cleanup"
        ));
        self.paths.log("shutdown: stopping runtime (panic cleanup)");
        // Ownership before marker: never announce shutdown for / delete shared
        // state of a newer runtime that already owns `runtime-cookie`.
        let still_owner =
            config::read_runtime_cookie(&self.paths).is_none_or(|cookie| cookie == self.cookie);
        let marker_mtime = if still_owner {
            match config::write_shutting_down_marker(&self.paths.config_dir, self.cookie) {
                Ok(()) => {
                    std::fs::metadata(config::shutting_down_marker_path(&self.paths.config_dir))
                        .and_then(|meta| meta.modified())
                        .ok()
                }
                Err(err) => {
                    self.paths.log(&format!(
                        "panic cleanup: could not write shutting-down marker: {err}"
                    ));
                    None
                }
            }
        } else {
            None
        };
        platform::set_main_wake(None);
        self.main_wake = None;
        self.ui_wake = None;
        self.tick_sink.clear();
        // Release the parent liveness sentinel first: the UI child (separate
        // process) notices it and runs its own close/save path, then exits.
        if let Some(lock) = self.parent_lock.take() {
            drop(lock);
        }
        if let Some(file) = self.parent_lock_file.take() {
            let _ = std::fs::remove_file(self.paths.config_dir.join(file));
        }
        // No per-cookie closing marker is left behind on the panic path; the
        // released parent lock (or PID death fallback) closes a live child.
        config::remove_ui_closing_marker(&self.paths.config_dir, self.cookie);
        if still_owner {
            // Flush a pending runtime-owned `enabled` toggle (same bounded
            // lock wait as normal cleanup) instead of dropping it on panic.
            if let Some(desired) = self.pending_enabled.take() {
                match config::update_settings_timeout(
                    &self.paths,
                    &self.shared.settings(),
                    |s| {
                        s.enabled = desired;
                    },
                    CLEANUP_TOGGLE_SAVE_TIMEOUT,
                ) {
                    Ok(SettingsSaveOutcome::Saved { .. }) => {
                        self.paths.log("panic cleanup: pending toggle flushed")
                    }
                    Ok(SettingsSaveOutcome::WriteLocked { .. }) => self
                        .paths
                        .log("panic cleanup: pending toggle skipped (write-locked)"),
                    Err(err) => self.paths.log(&format!(
                        "panic cleanup: final toggle save failed (bounded wait): {err}"
                    )),
                }
            }
            let request = &self.paths.second_instance_request;
            let request_mtime = std::fs::metadata(request)
                .and_then(|meta| meta.modified())
                .ok();
            if cleanup_should_remove_second_instance_request(
                request_mtime,
                marker_mtime,
                self.last_second_instance_poll,
            ) {
                let _ = std::fs::remove_file(request);
            }
            self.clear_runtime_snapshot();
        } else {
            self.pending_enabled = None;
        }
        // Panic cleanup is the exceptional path: remove our cookie only while
        // it is still ours (or when the file is missing/unparsable and we still
        // own the config dir) so the next runtime starts from a clean token.
        if !config::remove_runtime_cookie_if_owned(&self.paths, self.cookie)
            && still_owner
            && config::read_runtime_cookie(&self.paths).is_none()
        {
            config::remove_runtime_cookie(&self.paths);
        }
        self.paths
            .log("shutdown: panic cleanup complete (exiting non-zero)");
        config::flush_log();
    }
}

fn tray_tooltip(settings: &smoothscroll_core::settings::AppSettings) -> String {
    if settings.show_tray_icon_state {
        // Localized state text (`tray.status_on`/`tray.status_off`), e.g.
        // "SmoothScroll · ON" in English, "SmoothScroll · 开" in Chinese; the
        // product name stays untranslated and `"SmoothScroll"` remains the
        // plain fallback when the state suffix is disabled.
        let i18n = crate::i18n::I18n::new(&settings.language);
        let state = if settings.enabled {
            i18n.t_ref("tray.status_on")
        } else {
            i18n.t_ref("tray.status_off")
        };
        format!("SmoothScroll · {state}")
    } else {
        "SmoothScroll".to_owned()
    }
}

/// True when `--config-dir` was passed explicitly with an empty/whitespace
/// value (including a trailing `--config-dir` with no following argument,
/// represented as `Some("")` by the parser). `None` means "not passed" and
/// still resolves to the default config dir.
fn empty_config_dir_requested(args: &Args) -> bool {
    args.config_dir
        .as_deref()
        .is_some_and(|dir| dir.trim().is_empty())
}

/// True when `--config-dir` carries a non-empty path that is neither absolute
/// nor drive-relative (drive-relative forms have their own message). The help
/// text promises an absolute path: a relative path resolves against the
/// process cwd, so a second launch from another directory would address a
/// different config dir/instance key (audit R-8). UNC paths
/// (`\\server\share\...`) and `\\?\` paths report `is_absolute() == true` on
/// Windows and stay allowed.
fn relative_config_dir_requested(args: &Args) -> bool {
    args.config_dir
        .as_deref()
        .filter(|dir| !dir.trim().is_empty())
        .filter(|dir| !config::is_drive_relative_config_dir(dir))
        .is_some_and(|dir| !Path::new(dir).is_absolute())
}

/// `Instant::now() - duration` without the std underflow panic on a freshly
/// booted machine (uptime shorter than the duration).
fn now_minus(duration: Duration) -> Instant {
    Instant::now()
        .checked_sub(duration)
        .unwrap_or_else(Instant::now)
}

/// Whether cleanup should delete a pending `second-instance.json` (audit R-3).
///
/// Only a request the dying runtime can PROVE predates both its shutting-down
/// marker and its last main-loop poll is deleted: such a request belongs to a
/// runtime that has stopped polling (it existed before our last poll and would
/// otherwise fire on a later launch). A request with a mtime at/after either
/// timestamp was written by a next-generation second launch that saw the
/// marker or arrived after the last poll; keep it (the next runtime / the
/// second launch's own handshake handles it). Missing mtimes (marker write
/// failed, metadata unavailable, or never polled) also keep the request — the
/// next runtime's 10 s staleness check bounds how long a leftover can live.
/// Equal mtimes are kept for coarse-timestamp filesystems (FAT/exFAT).
fn cleanup_should_remove_second_instance_request(
    request_mtime: Option<SystemTime>,
    marker_mtime: Option<SystemTime>,
    last_poll_mtime: Option<SystemTime>,
) -> bool {
    match (request_mtime, marker_mtime, last_poll_mtime) {
        (Some(request), Some(marker), Some(poll)) => request < marker && request < poll,
        _ => false,
    }
}

/// Result of forwarding a second launch to an existing runtime.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SecondLaunchOutcome {
    /// The live runtime claimed the request (or the legacy tray fallback ran):
    /// this process exits 0.
    Forwarded,
    /// The old runtime shut down/released the mutex while we were forwarding:
    /// our request was withdrawn (or belongs to nobody) and this launch should
    /// retry acquiring the single-instance mutex and start its own runtime.
    RetryAcquire,
}

/// Decision for one poll of the second-launch forwarding handshake.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum HandshakeStep {
    /// The live runtime consumed our request (file gone, mutex still held, no
    /// shutdown marker): forwarding succeeded.
    Consumed,
    /// The holder entered shutdown cleanup, released the mutex, or our request
    /// disappeared without a live holder: withdraw our request and retry as a
    /// new runtime.
    RetryAcquire,
    /// Wait budget exhausted while a live holder still exists and our request
    /// is still pending: leave it for the runtime to consume later.
    TimedOut,
    /// Everyone still looks alive; keep polling until the budget expires.
    KeepWaiting,
}

/// Pure forwarding-handshake policy. The second launch polls quickly after
/// writing `second-instance.json` so a live runtime returns as soon as it
/// claims the request, while a dying runtime's late shutdown marker (or mutex
/// release) tells the second launch to withdraw its own request and start a
/// new runtime instead of letting old cleanup delete the request.
fn second_launch_handshake_step(
    request_present: bool,
    marker_present: bool,
    mutex_held: bool,
    waited: Duration,
    max_wait: Duration,
) -> HandshakeStep {
    if marker_present || !mutex_held {
        HandshakeStep::RetryAcquire
    } else if !request_present {
        HandshakeStep::Consumed
    } else if waited >= max_wait {
        HandshakeStep::TimedOut
    } else {
        HandshakeStep::KeepWaiting
    }
}

/// Remove `second-instance.json` only if it still holds our own request nonce
/// (never delete a newer launch's replacement request).
fn withdraw_own_second_instance_request(path: &Path, nonce: u64) -> bool {
    match SecondInstanceRequest::read(path) {
        Some(existing) if existing.nonce == nonce => std::fs::remove_file(path).is_ok(),
        _ => false,
    }
}

/// Pre-runtime panic guard: if setup between cookie/parent-lock creation and
/// the main `catch_unwind` panics, release the lock and remove the sentinel
/// and our cookie so no stale runtime files are left behind.
struct StartupFilesGuard {
    paths: AppPaths,
    cookie: u64,
    parent_lock_file: Option<String>,
    parent_lock: Option<platform::FileLock>,
    armed: bool,
}

impl StartupFilesGuard {
    fn new(
        paths: &AppPaths,
        cookie: u64,
        parent_lock_file: Option<String>,
        parent_lock: Option<platform::FileLock>,
    ) -> Self {
        Self {
            paths: paths.clone(),
            cookie,
            parent_lock_file,
            parent_lock,
            armed: true,
        }
    }

    fn take_parent_lock(&mut self) -> Option<platform::FileLock> {
        self.parent_lock.take()
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for StartupFilesGuard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if let Some(lock) = self.parent_lock.take() {
            drop(lock);
        }
        if let Some(file) = self.parent_lock_file.take() {
            let _ = std::fs::remove_file(self.paths.config_dir.join(file));
        }
        config::remove_ui_closing_marker(&self.paths.config_dir, self.cookie);
        if config::read_runtime_cookie(&self.paths) == Some(self.cookie) {
            let _ = std::fs::remove_file(&self.paths.runtime_cookie);
        }
    }
}

/// Extract a printable message from a `catch_unwind` panic payload.
fn panic_message(payload: &(dyn std::any::Any + Send)) -> String {
    if let Some(message) = payload.downcast_ref::<&str>() {
        (*message).to_owned()
    } else if let Some(message) = payload.downcast_ref::<String>() {
        message.clone()
    } else {
        "unknown panic payload".to_owned()
    }
}

/// Single-instance mutex name: the default config dir keeps the historical
/// `SmoothScrollNative` name, a custom `--config-dir` gets a per-config-dir
/// suffix (same key as the tray window class / wake events / settings lock).
fn single_instance_name(config_dir: &Path) -> String {
    if config::is_custom_config_dir(config_dir) {
        format!(
            "SmoothScrollNative_{}",
            config::tray_instance_key(config_dir)
        )
    } else {
        "SmoothScrollNative".to_owned()
    }
}

/// What a second launch should do after failing to acquire the single-instance
/// mutex.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SecondLaunchWait {
    /// A runtime is in shutdown cleanup (its `shutting-down` marker is
    /// present): wait for it to release the mutex, then start our own runtime.
    Retry,
    /// The mutex is held by a live runtime that is not shutting down (or the
    /// wait budget is exhausted): forward a request to it as before.
    Forward,
}

/// What `run()` should do with one single-instance acquisition result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum InstanceAcquireAction {
    /// We own the mutex: start the resident runtime normally.
    StartOwned,
    /// Another runtime owns the mutex: wait out a shutting-down holder or
    /// forward a request to the live runtime (then exit 0).
    WaitOrForward,
    /// The OS could not create/open the instance mutex: log and start without
    /// the guard; never treat this as "another instance is running" and never
    /// write a `second-instance.json` request.
    StartWithoutGuard,
}

/// Pure mapping from the platform's three-way acquisition status to the app's
/// start policy (audit P3 single-instance tri-state consumer). Only
/// `AlreadyRunning` means a live instance exists; `Error` must not be treated
/// like `AlreadyRunning` (the pre-tri-state `Option` wrapper collapsed both to
/// `None`, which silently forwarded/exit-0 on mutex-creation failures).
fn instance_acquire_action(status: &platform::SingleInstanceAcquire) -> InstanceAcquireAction {
    match status {
        platform::SingleInstanceAcquire::Acquired(_) => InstanceAcquireAction::StartOwned,
        platform::SingleInstanceAcquire::AlreadyRunning => InstanceAcquireAction::WaitOrForward,
        platform::SingleInstanceAcquire::Error(_) => InstanceAcquireAction::StartWithoutGuard,
    }
}

/// Result of the runtime's single-instance guard for a normal launch.
enum SingleInstanceGuard {
    /// We own the instance mutex and may start as the resident runtime.
    Acquired(platform::SingleInstance),
    /// Another live runtime owns the mutex (or kept it past our shutdown wait
    /// budget): forward a request to it and exit 0.
    Forward,
    /// The OS could not create/open the instance mutex: start without the
    /// guard; the caller logs the error (config log + fallback startup log).
    Unavailable(String),
}

/// Pure wait-loop decision for a second launch that failed to acquire the
/// single-instance mutex (audit P2-8). Keep retrying while the holder has
/// announced shutdown cleanup and the bounded wait budget has not elapsed;
/// otherwise fall back to forwarding a request.
fn second_launch_wait_step(
    marker_present: bool,
    waited: Duration,
    max_wait: Duration,
) -> SecondLaunchWait {
    if marker_present && waited < max_wait {
        SecondLaunchWait::Retry
    } else {
        SecondLaunchWait::Forward
    }
}

/// Acquire the single-instance mutex, waiting out a runtime that is in shutdown
/// cleanup. The shutting-down runtime holds the mutex through `cleanup` and
/// releases it when `run` returns, so a launch that arrives meanwhile would
/// otherwise write a request nobody consumes and exit 0 with no runtime left
/// (audit P2-8). Waiting lets this launch start its own runtime as soon as the
/// old one exits.
///
/// Returns [`SingleInstanceGuard::Forward`] when another live runtime owns the
/// mutex and is not shutting down (or the bounded `SHUTDOWN_WAIT_MAX` elapsed):
/// the caller then forwards a request as before. Returns
/// [`SingleInstanceGuard::Unavailable`] when the OS cannot create/open the
/// mutex at all (never treated as another instance).
fn acquire_single_instance_or_wait(paths: &AppPaths) -> SingleInstanceGuard {
    let name = single_instance_name(&paths.config_dir);
    let mut started = Instant::now();
    let mut first_attempt = true;
    let mut settle_checked = false;
    loop {
        let status = platform::acquire_single_instance_status(&name);
        match instance_acquire_action(&status) {
            InstanceAcquireAction::StartOwned => {
                if let platform::SingleInstanceAcquire::Acquired(instance) = status {
                    return SingleInstanceGuard::Acquired(instance);
                }
            }
            InstanceAcquireAction::StartWithoutGuard => {
                if let platform::SingleInstanceAcquire::Error(err) = status {
                    return SingleInstanceGuard::Unavailable(err);
                }
            }
            // AlreadyRunning: another runtime owns the mutex (or the status is
            // still changing); fall through to the shutdown-wait logic.
            InstanceAcquireAction::WaitOrForward => {}
        }
        if first_attempt {
            first_attempt = false;
            started = Instant::now();
        }
        let marker_present = config::is_shutting_down(&paths.config_dir);
        if !marker_present && !settle_checked {
            // The holder may have just left its main loop and not written the
            // shutdown marker yet; give it a brief moment before deciding this
            // is a normal live runtime to forward to.
            settle_checked = true;
            std::thread::sleep(SHUTDOWN_MARKER_SETTLE);
            continue;
        }
        if second_launch_wait_step(marker_present, started.elapsed(), SHUTDOWN_WAIT_MAX)
            == SecondLaunchWait::Forward
        {
            return SingleInstanceGuard::Forward;
        }
        std::thread::sleep(SHUTDOWN_WAIT_STEP);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AutostartAction {
    /// Settings were corrupt, unreadable or newer-schema: `start_with_os=false`
    /// is only the fallback default, never evidence of the user's preference.
    SkipWriteLocked,
    Enable,
    Disable,
    Noop,
}

/// Decide what startup HKCU Run reconciliation should do. Never removes or
/// rewrites the Run value from fallback defaults when the settings file is
/// write-locked (corrupt/unreadable/newer schema).
fn autostart_action(
    write_locked: bool,
    want_autostart: bool,
    targets_self: bool,
    has_entry: bool,
) -> AutostartAction {
    if write_locked {
        return AutostartAction::SkipWriteLocked;
    }
    if want_autostart && !targets_self {
        AutostartAction::Enable
    } else if !want_autostart && has_entry {
        AutostartAction::Disable
    } else {
        AutostartAction::Noop
    }
}

/// Launch/navigation flags a second instance forwards to the running runtime.
fn second_instance_options(args: &Args) -> UiLaunchOptions {
    UiLaunchOptions {
        tab: args.tab.clone(),
        scroll: (args.scroll > 0.0).then_some(args.scroll),
        topmost: args.topmost,
        no_auto_close: args.no_auto_close,
    }
}

/// Forward a second launch to the running runtime.
///
/// Writes the one-shot `second-instance.json` request carrying the second
/// launch's `--tray-panel`/`--tab`/`--scroll`/`--topmost`/`--no-auto-close`
/// flags (previously parsed and dropped) and signals the per-launch main wake
/// event when `runtime-cookie` is readable. The runtime consumes the file on
/// its next loop tick (≤1 s even if the wake event/cookie is not ready yet),
/// then forwards the options to a live UI child via `ui-request.json` or
/// passes them as spawn args to a new child. If the request file cannot be
/// written, fall back to the legacy cookie/tray-message activation.
///
/// Exit 0 either way: a second launch must not start a competing runtime on the
/// same config dir.
fn signal_existing_runtime(paths: &AppPaths, args: &Args) -> SecondLaunchOutcome {
    let marker_at_start = config::is_shutting_down(&paths.config_dir);
    if marker_at_start {
        paths.log(
            "second launch: shutting-down marker still present after wait; forwarding request to the running instance",
        );
    }
    let request =
        SecondInstanceRequest::from_options(args.tray_panel, &second_instance_options(args));
    if !request.write(&paths.second_instance_request) {
        paths.log("second launch: could not write request file; falling back to tray activation");
        if config::is_shutting_down(&paths.config_dir) {
            paths.log(
                "second launch: shutting-down marker present and request write failed; retrying as new runtime",
            );
            return SecondLaunchOutcome::RetryAcquire;
        }
        let instance = config::tray_instance_key(&paths.config_dir);
        let deadline = Instant::now() + Duration::from_millis(1500);
        loop {
            if let Some(cookie) = config::read_runtime_cookie(paths) {
                if platform::signal_existing_instance_with_cookie_and_instance(cookie, &instance) {
                    return SecondLaunchOutcome::Forwarded;
                }
            }
            if Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        paths.log(
            "second launch: running instance not reachable (runtime-cookie missing/stale or tray host window not found); exiting",
        );
        return SecondLaunchOutcome::Forwarded;
    }
    paths.log("second launch: request forwarded to the running runtime");
    if let Some(cookie) = config::read_runtime_cookie(paths) {
        if let Some(wake) = platform::WakeEvent::open_or_create(&config::main_wake_event_name(
            &paths.config_dir,
            cookie,
        )) {
            wake.signal();
        }
    }
    // Handshake: poll briefly for the live runtime to claim the request (`file
    // gone` while it still holds the mutex). If the runtime starts shutdown
    // cleanup (shutting-down marker appears) or releases the mutex, withdraw
    // our own request and retry acquiring the mutex so the request is never
    // swallowed by old cleanup (audit R-3). Normal live runtimes consume the
    // request quickly (wake event / <=1 s main loop), so polling at 10 ms adds
    // no noticeable latency once it is consumed.
    let instance_name = single_instance_name(&paths.config_dir);
    let started = Instant::now();
    loop {
        let marker_present = config::is_shutting_down(&paths.config_dir);
        let request_present = paths.second_instance_request.is_file();
        let probed_at_timeout = started.elapsed() >= SECOND_LAUNCH_ACK_MAX;
        // Avoid probing/acquiring the mutex every poll in the common live case;
        // only probe when the request vanished, the marker appeared, or the
        // wait budget is about to expire.
        let mutex_held = if marker_present {
            true
        } else if !request_present || probed_at_timeout {
            match instance_acquire_action(&platform::acquire_single_instance_status(&instance_name))
            {
                // Acquired(_) guard is dropped here; RetryAcquire re-acquires
                // it cleanly through the normal wait/start path.
                InstanceAcquireAction::StartOwned => false,
                _ => true,
            }
        } else {
            true
        };
        match second_launch_handshake_step(
            request_present,
            marker_present,
            mutex_held,
            started.elapsed(),
            SECOND_LAUNCH_ACK_MAX,
        ) {
            HandshakeStep::Consumed => {
                paths.log("second launch: request consumed by running runtime");
                return SecondLaunchOutcome::Forwarded;
            }
            HandshakeStep::RetryAcquire => {
                if marker_present && mutex_held && marker_at_start {
                    // We already waited the full shutdown budget and the old
                    // holder has not released the mutex: avoid an unbounded
                    // retry loop, keep the legacy forward fallback.
                    paths.log(
                        "second launch: shutting-down runtime did not release mutex; leaving request for it",
                    );
                    return SecondLaunchOutcome::Forwarded;
                }
                let withdrawn = request_present
                    && withdraw_own_second_instance_request(
                        &paths.second_instance_request,
                        request.nonce,
                    );
                paths.log(if marker_present {
                    "second launch: runtime is shutting down; withdrawing request and retrying as new runtime"
                } else {
                    "second launch: instance mutex became available; withdrawing request and retrying as new runtime"
                });
                if request_present && !withdrawn {
                    paths.log(
                        "second launch: could not withdraw request (file changed/unreadable); leaving it for the next runtime",
                    );
                }
                return SecondLaunchOutcome::RetryAcquire;
            }
            HandshakeStep::TimedOut => {
                paths.log(
                    "second launch: request still pending after handshake timeout; leaving it for the running runtime",
                );
                return SecondLaunchOutcome::Forwarded;
            }
            HandshakeStep::KeepWaiting => std::thread::sleep(SECOND_LAUNCH_ACK_POLL),
        }
    }
}
