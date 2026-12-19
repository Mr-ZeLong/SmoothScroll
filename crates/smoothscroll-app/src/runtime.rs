//! Long-lived tray runtime: owns the Win32 mouse hook, engine worker, pacer,
//! tray icon, global hotkey and settings persistence. The eframe UI runs on a
//! separate, on-demand thread (see `ui::run`) so background memory stays low
//! while only the tray is active.

use smoothscroll_core::routing::{
    classify_input_source, resolve_route, RouteDecision, RouteInput,
};
use smoothscroll_core::stats::DailyStats;
use smoothscroll_platform as platform;
use smoothscroll_platform::{PacerMode, RawWheelEvent, TrayEvent};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, RwLock};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

use crate::config::{self, AppPaths};
use crate::engine_worker::{spawn_engine_worker, EngineMsg, WheelJob};
use crate::shared::{RuntimeFile, Shared, UiEvent, UiRequest, UiRequestFile};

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
                platform::signal_existing_instance();
                return 0;
            }
        }
    } else {
        None
    };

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

    let routing = Arc::new(RwLock::new(loaded.settings.clone()));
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
        wheel_tx: None,
        engine_thread: None,
        hook: None,
        pacer: None,
        pacer_compositor: false,
        tray: None,
        tray_rx: None,
        hotkey: None,
        hotkey_rx: None,
        ui_child: None,
        ui_child_pid,
        dirty: false,
        save_failures: 0,
        dirty_since: None,
        last_stats_saved: shared.stats(),
        last_stats_check: Instant::now(),
        last_foreground_poll: Instant::now() - Duration::from_secs(10),
        last_settings_saved: loaded.settings.clone(),
        settings_mtime,
        last_file_poll: Instant::now(),
        last_runtime_write: Instant::now() - Duration::from_secs(10),
        last_runtime_json: String::new(),
    };

    runtime.start_runtime();
    runtime.main_loop()
}

fn load_shared(paths: &AppPaths, args: &Args) -> (Arc<Shared>, config::LoadedSettings) {
    let loaded = config::load_settings(&paths.settings, paths);
    let today = platform::local_date_string();
    let stats = StatsTrackerLoad::load(&paths.stats, &today);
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
        inner.autostart_allowed =
            !args.ui_only && !config::is_custom_config_dir(&paths.config_dir);
        if let Some(tab) = &args.tab {
            inner.active_tab = crate::shared::Tab::parse(tab);
        }
    }
    (shared, loaded)
}

/// Apply a runtime snapshot written by the tray runtime to a UI child's
/// shared state.
fn apply_runtime_file(shared: &Shared, rt: &RuntimeFile) {
    let mut inner = shared.lock();
    inner.os_reduce_motion = rt.os_reduce_motion;
    inner.runtime.hook_ok = rt.hook_ok;
    inner.runtime.hook_error = rt.hook_error.clone();
    inner.runtime.hotkey_ok = rt.hotkey_ok;
    inner.runtime.hotkey_error = rt.hotkey_error.clone();
    inner.runtime.compositor_active = rt.compositor_active;
    inner.runtime.pacer_label = rt.pacer_label.clone();
    if rt.app_process.is_empty() {
        inner.current_app = None;
    } else {
        inner.current_app = Some(platform::AppTarget {
            process_name: rt.app_process.clone(),
            display_name: rt.app_display.clone(),
            ..Default::default()
        });
    }
}

/// In-process UI preview for screenshots/tests: no hook, tray, hotkey or
/// child process; runtime status is reported from the configured settings.
fn run_ui_only(args: Args) -> i32 {
    let paths = AppPaths::resolve(args.config_dir.as_deref());
    let _ = paths.ensure_dirs();
    let (shared, _loaded) = load_shared(&paths, &args);
    let settings = shared.settings();
    shared.set_runtime(|r| {
        r.hook_ok = true;
        r.hook_error = None;
        r.tray_ok = true;
        r.hotkey_ok = settings.enable_global_hotkey;
        r.compositor_active = settings.compositor_pacing;
        r.pacer_label = if settings.compositor_pacing {
            "Compositor / VSync".to_owned()
        } else {
            "High-resolution timer".to_owned()
        };
    });
    // Seed the current-app row for previews (the real runtime polls this
    // continuously and publishes it via ui-runtime.json).
    if let Some(app) = platform::foreground_app() {
        if app.pid != std::process::id() {
            shared.update_current_app(Some(app));
        }
    }
    let request = if args.tray_panel {
        let (cx, cy) = platform::cursor_position();
        let monitors = platform::list_monitors();
        let mon = monitors
            .iter()
            .find(|m| cx >= m.x && cx < m.x + m.width_px && cy >= m.y && cy < m.y + m.height_px)
            .or_else(|| monitors.iter().find(|m| m.is_primary))
            .cloned();
        let (work, dpi) = match mon {
            Some(m) => ((m.work_x, m.work_y, m.work_width_px, m.work_height_px), m.dpi.max(96)),
            None => ((0, 0, 1920, 1040), 96),
        };
        UiRequest::ShowTray { cursor: (cx, cy), work, dpi }
    } else {
        UiRequest::ShowSettings
    };
    shared.request_ui(request);
    let (tx, _rx) = mpsc::channel::<UiEvent>();
    paths.log("ui-only preview start");
    crate::ui::run(shared, tx);
    paths.log("ui-only preview exit");
    0
}

/// On-demand UI child process spawned by the tray runtime. Runs eframe on the
/// process main thread; exits when the window closes so all UI/GL memory is
/// returned to the OS.
fn run_ui_child(args: Args) -> i32 {
    let paths = AppPaths::resolve(args.config_dir.as_deref());
    let _ = paths.ensure_dirs();
    let (shared, _loaded) = load_shared(&paths, &args);
    let rt_path = paths.config_dir.join("ui-runtime.json");
    if let Some(rt) = RuntimeFile::read(&rt_path) {
        apply_runtime_file(&shared, &rt);
    }
    let request = if args.tray_panel {
        UiRequest::ShowTray {
            cursor: args.cursor,
            work: args.work,
            dpi: args.dpi,
        }
    } else {
        UiRequest::ShowSettings
    };
    shared.request_ui(request);
    paths.log("ui child starting");
    if let Some(parent_pid) = args.parent_pid {
        spawn_parent_watchdog(parent_pid, shared.clone());
    }
    let (tx, _rx) = mpsc::channel::<UiEvent>();
    crate::ui::run_client(shared, tx);
    paths.log("ui child exited");
    0
}

/// Exit the on-demand UI child if the tray runtime that spawned it disappears
/// without running cleanup (crash/Task Manager/Stop-Process), so a settings
/// window is never orphaned and left saving settings next to a new runtime.
fn spawn_parent_watchdog(parent_pid: u32, shared: Arc<Shared>) {
    let _ = std::thread::Builder::new()
        .name("smoothscroll-ui-watchdog".to_owned())
        .spawn(move || loop {
            std::thread::sleep(Duration::from_millis(500));
            if parent_process_alive(parent_pid) {
                continue;
            }
            shared.log(&format!(
                "ui child: parent runtime pid={parent_pid} is gone; closing"
            ));
            shared.request_ui_close();
            // Give the normal close path (flush + exit) a moment; if the UI
            // thread is stuck (e.g. GL/event-loop failure), exit hard.
            std::thread::sleep(Duration::from_millis(1500));
            std::process::exit(0);
        });
}

#[cfg(windows)]
fn parent_process_alive(pid: u32) -> bool {
    // Raw kernel32 FFI keeps the watchdog app-only without requiring another
    // windows-rs feature in Cargo.toml.
    #[link(name = "kernel32")]
    extern "system" {
        fn OpenProcess(
            desired_access: u32,
            inherit_handle: i32,
            process_id: u32,
        ) -> *mut core::ffi::c_void;
        fn WaitForSingleObject(handle: *mut core::ffi::c_void, milliseconds: u32) -> u32;
        fn CloseHandle(object: *mut core::ffi::c_void) -> i32;
    }
    const SYNCHRONIZE: u32 = 0x0010_0000;
    const WAIT_TIMEOUT: u32 = 0x0000_0102;
    // SAFETY: access flag/PID are plain values; a non-null handle is closed on
    // every path and only queried with a zero-timeout wait.
    unsafe {
        let handle = OpenProcess(SYNCHRONIZE, 0, pid);
        if handle.is_null() {
            return false;
        }
        let wait = WaitForSingleObject(handle, 0);
        let _ = CloseHandle(handle);
        wait == WAIT_TIMEOUT
    }
}

#[cfg(not(windows))]
fn parent_process_alive(_pid: u32) -> bool {
    true
}

fn file_mtime_opt(path: &Path) -> Option<SystemTime> {
    std::fs::metadata(path).ok().and_then(|m| m.modified().ok())
}

struct StatsTrackerLoad;
impl StatsTrackerLoad {
    fn load(path: &Path, today: &str) -> DailyStats {
        smoothscroll_core::stats::StatsTracker::load(path, today).today
    }
}

struct Runtime {
    args: Args,
    paths: AppPaths,
    shared: Arc<Shared>,
    routing: Arc<RwLock<smoothscroll_core::settings::AppSettings>>,
    os_reduce: Arc<AtomicBool>,
    active: Arc<AtomicBool>,
    wake: Option<platform::PacerWake>,
    wheel_tx: Option<Sender<EngineMsg>>,
    engine_thread: Option<JoinHandle<()>>,
    hook: Option<platform::MouseHook>,
    pacer: Option<platform::Pacer>,
    pacer_compositor: bool,
    tray: Option<platform::TrayIcon>,
    tray_rx: Option<Receiver<TrayEvent>>,
    hotkey: Option<platform::HotkeyService>,
    hotkey_rx: Option<Receiver<()>>,
    ui_child: Option<std::process::Child>,
    /// PID of the live UI child (0 when none). Shared with the hook callback
    /// and foreground poll so the child's windows count as own windows.
    ui_child_pid: Arc<AtomicU32>,
    dirty: bool,
    save_failures: u32,
    dirty_since: Option<Instant>,
    last_stats_saved: DailyStats,
    last_stats_check: Instant,
    last_foreground_poll: Instant,
    last_settings_saved: smoothscroll_core::settings::AppSettings,
    settings_mtime: Option<SystemTime>,
    last_file_poll: Instant,
    last_runtime_write: Instant,
    last_runtime_json: String,
}

impl Runtime {
    fn start_runtime(&mut self) {
        let settings = self.shared.settings();
        let (wheel_tx, wheel_rx) = mpsc::channel::<EngineMsg>();
        // Shared idle-gate wake event: the engine signals it on each wheel;
        // the pacer blocks on it while no motion is active instead of calling
        // DwmFlush continuously from the background.
        let wake = platform::PacerWake::new();
        if wake.is_none() {
            self.paths.log(
                "pacer wake event unavailable; idle gate falls back to 25 ms active polling",
            );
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
        let routing = self.routing.clone();
        let os_reduce = self.os_reduce.clone();
        let allow_injected = self.args.allow_injected
            || std::env::var("SMOOTHSCROLL_ALLOW_INJECTED").is_ok_and(|v| v == "1");
        let own_pid = std::process::id();
        let hook_tx = wheel_tx;
        let diag = self.shared.clone();
        let ui_pid = self.ui_child_pid.clone();
        let hook_result = platform::spawn_mouse_hook(move |event: RawWheelEvent| {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                hook_callback(
                    event,
                    &routing,
                    &os_reduce,
                    allow_injected,
                    own_pid,
                    &ui_pid,
                    &hook_tx,
                    &diag,
                )
            }))
            .unwrap_or(false)
        });
        match hook_result {
            Ok(hook) => {
                self.hook = Some(hook);
                self.shared.set_runtime(|r| {
                    r.hook_ok = true;
                    r.hook_error = None;
                });
                self.paths.log("mouse hook installed");
            }
            Err(err) => {
                self.paths.log(&format!("mouse hook failed: {err}"));
                self.shared.set_runtime(|r| {
                    r.hook_ok = false;
                    r.hook_error = Some(err);
                });
            }
        }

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
        match platform::spawn_tray(icon.to_vec(), 32, &tooltip) {
            Ok((tray, tray_rx)) => {
                self.tray = Some(tray);
                self.tray_rx = Some(tray_rx);
                self.shared.set_runtime(|r| {
                    r.tray_ok = true;
                    r.tray_error = None;
                });
            }
            Err(err) => {
                self.paths.log(&format!("tray icon failed: {err}"));
                self.shared.set_runtime(|r| {
                    r.tray_ok = false;
                    r.tray_error = Some(err);
                });
            }
        }
    }

    fn start_pacer(&mut self, compositor: bool) {
        if let Some(old) = self.pacer.take() {
            old.stop();
        }
        let mode = if compositor {
            PacerMode::Compositor
        } else {
            PacerMode::Timer
        };
        let refresh = platform::primary_refresh_hz().clamp(30, 240);
        let active = self.active.clone();
        let wake = self.wake.clone();
        let wheel_tx = match self.wheel_tx.clone() {
            Some(tx) => tx,
            None => return,
        };
        self.paths.log(&format!(
            "pacer start: mode={} refresh_hz={}",
            if compositor { "compositor" } else { "timer" },
            refresh
        ));
        let pacer = platform::spawn_pacer(mode, refresh, Some(active.clone()), wake, move || {
            if active.load(Ordering::Relaxed) {
                let now = platform::monotonic_ms() as f64;
                let _ = wheel_tx.send(EngineMsg::Tick(now));
            }
        });
        if !pacer.is_running() {
            self.paths.log("pacer failed to start; smooth motion will not advance");
        }
        self.pacer = Some(pacer);
        self.pacer_compositor = compositor;
        self.shared.set_runtime(|r| {
            r.compositor_active = compositor;
            r.pacer_label = if compositor {
                "Compositor / VSync".to_owned()
            } else {
                "High-resolution timer".to_owned()
            };
        });
    }

    fn apply_hotkey(&mut self, settings: &smoothscroll_core::settings::AppSettings) {
        let Some(hotkey) = self.hotkey.as_ref() else {
            return;
        };
        let result = if settings.enable_global_hotkey {
            hotkey.set(&settings.hotkey_accelerator)
        } else {
            // Empty accelerator unregisters; older platform builds report an
            // invalid-accelerator error after unregistering, which is fine.
            match hotkey.set("") {
                Ok(()) => Ok(()),
                Err(err) if err.contains("invalid hotkey") || err.contains("expected e.g.") => Ok(()),
                Err(err) => Err(err),
            }
        };
        match result {
            Ok(()) => {
                self.shared.set_runtime(|r| {
                    r.hotkey_ok = settings.enable_global_hotkey;
                    r.hotkey_error = None;
                });
            }
            Err(err) => {
                self.paths.log(&format!("hotkey registration failed: {err}"));
                self.shared.set_runtime(|r| {
                    r.hotkey_ok = false;
                    r.hotkey_error = Some(err);
                });
            }
        }
    }

    fn update_tray_tooltip(&self) {
        if let Some(tray) = self.tray.as_ref() {
            let settings = self.shared.settings();
            tray.set_tooltip(&tray_tooltip(&settings));
        }
    }

    fn main_loop(&mut self) -> i32 {
        // Seed the current-app snapshot before any UI opens so a tray-panel
        // launch immediately knows what was in the foreground.
        self.poll_foreground();
        self.poll_foreground();
        let settings = self.shared.settings();
        let should_open = self.args.tray_panel
            || self.args.show_settings
            || (!self.args.minimized
                && (!settings.start_minimized
                    || settings.onboarding_completed_at.is_none()));
        if self.args.tray_panel {
            self.open_tray_panel(None);
        } else if should_open {
            self.show_settings();
        }

        let mut quit = false;
        while !quit {
            // Reap the UI child process when its window closes.
            self.poll_ui_child();

            // --- tray clicks ----------------------------------------------
            let tray_events: Vec<TrayEvent> = self
                .tray_rx
                .as_ref()
                .map(|rx| rx.try_iter().collect())
                .unwrap_or_default();
            for event in tray_events {
                match event {
                    TrayEvent::LeftClick => self.toggle_smoothing(),
                    TrayEvent::LeftDoubleClick => self.show_settings(),
                    TrayEvent::RightClick { x, y } => self.open_tray_panel(Some((x, y))),
                    TrayEvent::OpenSettings => self.show_settings(),
                    TrayEvent::Quit => {
                        self.paths.log("tray quit requested");
                        quit = true;
                    }
                }
            }
            if quit {
                break;
            }

            // --- global hotkey --------------------------------------------
            let hotkey_pressed = self
                .hotkey_rx
                .as_ref()
                .map(|rx| rx.try_iter().count() > 0)
                .unwrap_or(false);
            if hotkey_pressed {
                self.toggle_smoothing();
            }

            // --- foreground/monitor polling --------------------------------
            if self.last_foreground_poll.elapsed() >= Duration::from_millis(250) {
                self.last_foreground_poll = Instant::now();
                self.poll_foreground();
            }

            // --- pick up settings written by the UI child -------------------
            if self.last_file_poll.elapsed() >= Duration::from_millis(150) {
                self.last_file_poll = Instant::now();
                self.poll_settings_reload();
                self.poll_stats_reset_request();
            }

            // --- publish runtime state for the UI child --------------------
            if self.last_runtime_write.elapsed() >= Duration::from_millis(200) {
                self.last_runtime_write = Instant::now();
                if self.ui_child.is_some() {
                    self.write_runtime_snapshot();
                }
            }

            // --- debounced own settings save -------------------------------
            // `dirty_since` doubles as the next allowed retry time after a
            // failed save (see `save_settings_now`).
            if self.dirty && self.dirty_since.is_none_or(|t| Instant::now() >= t) {
                self.save_settings_now();
            }

            // --- periodic stats save ---------------------------------------
            if self.last_stats_check.elapsed() >= Duration::from_millis(1000) {
                self.last_stats_check = Instant::now();
                self.save_stats();
            }

            std::thread::sleep(Duration::from_millis(15));
        }
        self.cleanup();
        0
    }

    fn poll_ui_child(&mut self) {
        if let Some(child) = self.ui_child.as_mut() {
            match child.try_wait() {
                Ok(Some(status)) => {
                    self.paths.log(&format!("ui child exited ({status})"));
                    self.ui_child = None;
                    self.ui_child_pid.store(0, Ordering::Release);
                }
                Ok(None) => {}
                Err(err) => {
                    self.paths.log(&format!("ui child wait failed: {err}"));
                    self.ui_child = None;
                    self.ui_child_pid.store(0, Ordering::Release);
                }
            }
        }
    }

    /// Reload settings when the UI child (or a manual edit) rewrites
    /// `settings.json`: routing, hotkey, tooltip and pacer follow immediately.
    fn poll_settings_reload(&mut self) {
        let Some(m) = file_mtime_opt(&self.paths.settings) else {
            // File temporarily missing (e.g. another process replacing it):
            // keep current state and retry on the next poll instead of
            // adopting fresh defaults.
            return;
        };
        if Some(m) == self.settings_mtime {
            return;
        }
        // Skip transient read errors without advancing `settings_mtime` so the
        // next poll retries; a real parse error still yields the corrupt lock.
        let Some(loaded) = config::load_settings_for_poll(&self.paths.settings, &self.paths) else {
            return;
        };
        self.settings_mtime = Some(m);
        let settings = loaded.settings;
        let changed = {
            let mut inner = self.shared.lock();
            let changed =
                inner.settings != settings || inner.write_lock != loaded.write_lock;
            inner.settings = settings.clone();
            inner.write_lock = loaded.write_lock;
            changed
        };
        if !changed {
            return;
        }
        self.paths.log("settings reloaded from disk");
        {
            let mut routing = self.routing.write().unwrap_or_else(|p| p.into_inner());
            *routing = settings.clone();
        }
        self.apply_hotkey(&settings);
        self.update_tray_tooltip();
        if settings.compositor_pacing != self.pacer_compositor && self.wheel_tx.is_some() {
            self.start_pacer(settings.compositor_pacing);
        }
        self.last_settings_saved = settings;
    }

    /// Publish current-app/runtime state to `ui-runtime.json`.
    fn write_runtime_snapshot(&mut self) {
        let rf = {
            let inner = self.shared.lock();
            let (app_process, app_display) = inner
                .current_app
                .as_ref()
                .map(|a| (a.process_name.clone(), a.display_name.clone()))
                .unwrap_or_default();
            RuntimeFile {
                app_process,
                app_display,
                hook_ok: inner.runtime.hook_ok,
                hook_error: inner.runtime.hook_error.clone(),
                hotkey_ok: inner.runtime.hotkey_ok,
                hotkey_error: inner.runtime.hotkey_error.clone(),
                compositor_active: inner.runtime.compositor_active,
                pacer_label: inner.runtime.pacer_label.clone(),
                os_reduce_motion: inner.os_reduce_motion,
            }
        };
        let json = serde_json::to_string(&rf).unwrap_or_default();
        let path = self.paths.config_dir.join("ui-runtime.json");
        // The cache is only valid while the file still exists: if it was
        // deleted/tampered, rewrite even when the snapshot is unchanged.
        if json == self.last_runtime_json && path.exists() {
            return;
        }
        if rf.write(&path) {
            self.last_runtime_json = json;
        }
    }

    fn toggle_smoothing(&mut self) {
        let settings = {
            let mut inner = self.shared.lock();
            inner.settings.enabled = !inner.settings.enabled;
            inner.settings.sanitize();
            inner.settings.clone()
        };
        {
            let mut routing = self.routing.write().unwrap_or_else(|p| p.into_inner());
            *routing = settings.clone();
        }
        self.update_tray_tooltip();
        self.paths
            .log(&format!("toggle smoothing -> {}", settings.enabled));
        self.save_settings_now();
    }

    fn poll_foreground(&self) {
        let own_pid = std::process::id();
        let ui_pid = self.ui_child_pid.load(Ordering::Acquire);
        if let Some(app) = platform::foreground_app() {
            let own_window = is_own_window_pid(app.pid, own_pid, ui_pid);
            if !own_window && !is_shell_process(&app.process_name) {
                let changed = {
                    let mut inner = self.shared.lock();
                    let changed = inner
                        .current_app
                        .as_ref()
                        .map(|a| a.pid != app.pid || a.process_name != app.process_name)
                        .unwrap_or(true);
                    if changed {
                        inner.current_app = Some(app.clone());
                    }
                    if !app.monitor_device.is_empty() {
                        inner.current_monitor = app.monitor_device.clone();
                    }
                    changed
                };
                let _ = changed;
            }
        }
        // OS reduced-motion may change while running.
        let reduce = platform::is_os_reduce_motion();
        if self.os_reduce.swap(reduce, Ordering::Relaxed) != reduce {
            self.shared.lock().os_reduce_motion = reduce;
            self.shared.wake_ui();
        }
    }

    fn show_settings(&mut self) {
        self.open_ui(UiRequest::ShowSettings);
    }

    fn open_tray_panel(&mut self, click: Option<(i32, i32)>) {
        let (cx, cy) = click.unwrap_or_else(platform::cursor_position);
        let monitors = platform::list_monitors();
        let mon = monitors
            .iter()
            .find(|m| cx >= m.x && cx < m.x + m.width_px && cy >= m.y && cy < m.y + m.height_px)
            .or_else(|| monitors.iter().find(|m| m.is_primary))
            .cloned();
        let (work, dpi) = match mon {
            Some(m) => (
                (m.work_x, m.work_y, m.work_width_px, m.work_height_px),
                m.dpi.max(96),
            ),
            None => ((0, 0, 1920, 1040), 96),
        };
        self.open_ui(UiRequest::ShowTray {
            cursor: (cx, cy),
            work,
            dpi,
        });
    }

    /// Spawn the on-demand UI child process, or forward the request to the
    /// existing child so it can switch/focus instead of silently dropping it.
    fn open_ui(&mut self, request: UiRequest) {
        if let Some(child) = self.ui_child.as_mut() {
            match child.try_wait() {
                Ok(None) => {
                    // A UI window is already open: hand the request to it via
                    // `ui-request.json` so second-instance activation and tray
                    // clicks focus/switch the existing window.
                    allow_ui_child_foreground();
                    let forwarded =
                        UiRequestFile::from_request(&request).write(&self.paths.ui_request);
                    if forwarded {
                        self.paths.log(&format!(
                            "ui request forwarded to existing child pid={}",
                            child.id()
                        ));
                    } else {
                        self.paths.log("failed to forward ui request to existing child");
                    }
                    return;
                }
                Ok(Some(status)) => {
                    self.paths.log(&format!("ui child exited ({status})"));
                    self.ui_child = None;
                    self.ui_child_pid.store(0, Ordering::Release);
                }
                Err(_) => {
                    self.ui_child = None;
                    self.ui_child_pid.store(0, Ordering::Release);
                }
            }
        }
        let Ok(exe) = std::env::current_exe() else {
            self.paths.log("cannot resolve current exe for UI child");
            return;
        };
        // Let the freshly spawned UI child call SetForegroundWindow even
        // though this runtime process may not currently own the foreground.
        allow_ui_child_foreground();
        // Drop any stale request from a previous UI session before spawning;
        // the child applies only requests written after this point.
        let _ = std::fs::remove_file(&self.paths.ui_request);
        let mut cmd = std::process::Command::new(exe);
        cmd.arg("--ui-child")
            .arg("--config-dir")
            .arg(&self.paths.config_dir)
            .arg("--parent-pid")
            .arg(std::process::id().to_string());
        match request {
            UiRequest::ShowSettings => {
                cmd.arg("--show-settings");
            }
            UiRequest::ShowTray { cursor, work, dpi } => {
                cmd.arg("--tray-panel")
                    .arg("--cursor")
                    .arg(format!("{},{}", cursor.0, cursor.1))
                    .arg("--work")
                    .arg(format!("{},{},{},{}", work.0, work.1, work.2, work.3))
                    .arg("--dpi")
                    .arg(dpi.to_string());
            }
        }
        {
            let inner = self.shared.lock();
            if inner.topmost {
                cmd.arg("--topmost");
            }
            if inner.no_auto_close {
                cmd.arg("--no-auto-close");
            }
        }
        match cmd.spawn() {
            Ok(child) => {
                let pid = child.id();
                self.paths.log(&format!("ui child spawned pid={pid}"));
                self.ui_child_pid.store(pid, Ordering::Release);
                self.ui_child = Some(child);
                self.write_runtime_snapshot();
            }
            Err(err) => {
                self.paths.log(&format!("failed to spawn UI child: {err}"));
                self.ui_child_pid.store(0, Ordering::Release);
            }
        }
    }

    fn save_settings_now(&mut self) {
        self.dirty = false;
        self.dirty_since = None;
        let (settings, locked) = {
            let inner = self.shared.lock();
            (inner.settings.clone(), inner.write_lock.is_some())
        };
        if locked {
            self.save_failures = 0;
            return;
        }
        if settings == self.last_settings_saved {
            self.save_failures = 0;
            return;
        }
        match config::save_settings(&self.paths.settings, &settings) {
            Ok(()) => {
                self.last_settings_saved = settings;
                self.settings_mtime = file_mtime_opt(&self.paths.settings);
                self.save_failures = 0;
            }
            Err(err) => {
                self.save_failures = self.save_failures.saturating_add(1);
                let backoff = config::save_retry_backoff(self.save_failures);
                self.paths.log(&format!(
                    "settings save failed (attempt {}): {err}; retrying in {} ms",
                    self.save_failures,
                    backoff.as_millis()
                ));
                self.dirty = true;
                self.dirty_since = Some(Instant::now() + backoff);
            }
        }
    }

    fn save_stats(&mut self) {
        let snapshot = self.shared.stats();
        if snapshot == self.last_stats_saved {
            return;
        }
        if write_stats(&self.paths.stats, &snapshot) {
            self.last_stats_saved = snapshot;
        }
    }

    /// Apply a stats-reset request written by the UI child. The runtime is the
    /// only `stats.json` writer, so the child resets its own view immediately
    /// and drops this one-shot request; here the runtime clears its in-memory
    /// stats and persists them so the reset is not overwritten by later saves.
    fn poll_stats_reset_request(&mut self) {
        let path = &self.paths.stats_reset_request;
        let Ok(text) = std::fs::read_to_string(path) else {
            return;
        };
        let _ = std::fs::remove_file(path);
        let requested_ms = text.trim().parse::<i64>().unwrap_or(0);
        let age_ms = now_unix_ms().saturating_sub(requested_ms);
        if requested_ms > 0 && age_ms <= STATS_RESET_REQUEST_MAX_AGE_MS {
            self.shared.reset_stats();
            let snapshot = self.shared.stats();
            if write_stats(&self.paths.stats, &snapshot) {
                self.last_stats_saved = snapshot;
                self.paths.log("stats reset requested by UI; cleared and saved");
            } else {
                self.paths
                    .log("stats reset requested by UI, but saving stats.json failed");
            }
        } else {
            self.paths.log(&format!(
                "stats reset request ignored (stale/invalid, age {} ms)",
                age_ms
            ));
        }
    }

    fn cleanup(&mut self) {
        self.paths.log("shutdown: stopping runtime");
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
        // Persist any unsaved changes unless the file is write-locked.
        let locked = self.shared.lock().write_lock.is_some();
        if !locked {
            let settings = self.shared.settings();
            if settings != self.last_settings_saved {
                if let Err(err) = config::save_settings(&self.paths.settings, &settings) {
                    self.paths.log(&format!("final settings save failed: {err}"));
                }
            }
        }
        // Apply a pending stats reset before persisting the final snapshot.
        self.poll_stats_reset_request();
        self.save_stats();
        self.paths.log("shutdown complete");
    }
}

fn write_stats(path: &Path, stats: &DailyStats) -> bool {
    let Ok(json) = serde_json::to_string_pretty(stats) else {
        return false;
    };
    config::write_file_atomic(path, json.as_bytes()).is_ok()
}

fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Let the UI child (spawned or already running) bring itself to the
/// foreground even though this runtime process may not own the foreground.
fn allow_ui_child_foreground() {
    #[cfg(windows)]
    unsafe {
        let _ = windows::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow(
            windows::Win32::UI::WindowsAndMessaging::ASFW_ANY,
        );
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

fn is_shell_process(process_name: &str) -> bool {
    matches!(
        process_name.to_ascii_lowercase().as_str(),
        "explorer.exe"
            | "shellexperiencehost.exe"
            | "startmenuexperiencehost.exe"
            | "searchhost.exe"
            | "searchapp.exe"
            | "textinputhost.exe"
            | "applicationframehost.exe"
            | "lockapp.exe"
    )
}

/// True when `target_pid` belongs to this runtime or to the on-demand UI child
/// that runs the same executable in a separate process. A zero `ui_child_pid`
/// means "no live UI child" and never matches anything.
fn is_own_window_pid(target_pid: u32, own_pid: u32, ui_child_pid: u32) -> bool {
    target_pid == own_pid || (ui_child_pid != 0 && target_pid == ui_child_pid)
}

/// Runs on the low-level hook thread. Must stay fast and never leak the raw
/// physical event unless it is explicitly captured.
fn hook_callback(
    event: RawWheelEvent,
    routing: &Arc<RwLock<smoothscroll_core::settings::AppSettings>>,
    os_reduce: &Arc<AtomicBool>,
    allow_injected: bool,
    own_pid: u32,
    ui_child_pid: &Arc<AtomicU32>,
    wheel_tx: &Sender<EngineMsg>,
    diag: &Shared,
) -> bool {
    // Our own injected output must always reach the target application.
    if event.extra_info == OWN_MARKER {
        return false;
    }
    if event.injected && !allow_injected {
        return false;
    }
    // `--allow-injected` lets tests drive the full pipeline with SendInput;
    // injected events do not carry a resolved target, so resolve under cursor.
    let target = match event.target.clone() {
        Some(target) => target,
        None if event.injected && allow_injected => match platform::app_under_cursor() {
            Some(target) => target,
            None => return false,
        },
        None => return false,
    };
    let source = classify_input_source(event.delta, event.touchpad_device);
    // The on-demand UI is a child process with its own PID: treat both the
    // runtime PID and the live UI-child PID as "own window" so wheels over
    // settings/tray panel always pass through (routing also checks own_window).
    let ui_pid = ui_child_pid.load(Ordering::Acquire);
    let own_window = is_own_window_pid(target.pid, own_pid, ui_pid);
    let os_reduce_motion = os_reduce.load(Ordering::Relaxed);
    let decision: RouteDecision = {
        let settings = routing.read().unwrap_or_else(|p| p.into_inner());
        let input = RouteInput {
            process_name: &target.process_name,
            monitor_device_name: &target.monitor_device,
            monitor_height_px: target.monitor_height_px,
            device_key: event.device_key.as_deref(),
            modifiers: event.modifiers,
            axis: event.axis,
            source,
            delta: event.delta,
            target_elevated: target.is_elevated,
            target_windows_app: target.is_windows_app,
            os_reduce_motion,
            own_window,
        };
        resolve_route(&settings, &input)
    };
    if !decision.capture {
        if allow_injected && event.injected {
            diag.log(&format!(
                "wheel raw={} not captured pass={:?} target={} enabled={}",
                event.delta,
                decision.pass,
                target.process_name,
                {
                    let s = routing.read().unwrap_or_else(|p| p.into_inner());
                    s.enabled
                }
            ));
        }
        return false;
    }
    wheel_tx
        .send(EngineMsg::Wheel(WheelJob {
            decision,
            at_ms: event.time_ms as f64,
            raw_delta: event.delta,
            source,
        }))
        .is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_window_pid_covers_runtime_and_ui_child() {
        assert!(is_own_window_pid(10, 10, 0));
        assert!(is_own_window_pid(20, 10, 20));
        assert!(!is_own_window_pid(30, 10, 20));
        // A zero UI-child PID must never make PID 0 / unknown match.
        assert!(!is_own_window_pid(0, 10, 0));
    }

    #[test]
    fn save_retry_backoff_is_sane() {
        assert_eq!(
            config::save_retry_backoff(1),
            Duration::from_millis(500)
        );
        assert_eq!(
            config::save_retry_backoff(2),
            Duration::from_millis(1000)
        );
        assert_eq!(
            config::save_retry_backoff(99),
            Duration::from_millis(8000)
        );
    }
}
