//! On-demand UI child process: preview (`--ui-only`), spawn/forward/watchdog and
//! the in-process UI-child lifecycle methods on [`Runtime`].

use crate::shared::{
    RuntimeFile, SecondInstanceRequest, UiLaunchOptions, UiRequest, UiRequestFile,
};

use super::pacer::pacer_label;
use super::snapshot::apply_runtime_file;
use super::*;

/// Hotkey status reported by the `--ui-only` preview: same effective rule as
/// the live runtime (`enable_global_hotkey` AND a non-empty accelerator), so a
/// preview never shows an empty-accelerator hotkey as active while the runtime
/// reports it disabled (audit P3).
pub(super) fn preview_hotkey_status(enable_global_hotkey: bool, accelerator: &str) -> bool {
    super::settings::hotkey_effective(enable_global_hotkey, accelerator)
}

/// In-process UI preview for screenshots/tests: no hook, tray, hotkey or
/// child process; runtime status is reported from the configured settings.
/// The preview is **read-only** for settings AND the config dir: file logging
/// is disabled before any log line is emitted and `load_shared` uses the
/// read-only loader, so an old-preset or corrupt config is never migrated,
/// backed up or otherwise modified and `logs/` is never created. Exits 1 when
/// eframe fails to start/run so a failed preview is distinguishable from a
/// clean close.
pub(super) fn run_ui_only(args: Args) -> i32 {
    // Suppress all async file logging for this process before load_shared or
    // any preview log line can create `<config_dir>/logs/`.
    config::set_file_logging_disabled(true);
    let paths = AppPaths::resolve(args.config_dir.as_deref());
    let (shared, _loaded) = load_shared(&paths, &args);
    let settings = shared.settings();
    let preview_refresh_hz = if settings.compositor_pacing {
        platform::primary_refresh_hz()
    } else {
        platform::cursor_refresh_hz()
    }
    .clamp(30, 240);
    // Same effective rule as the live runtime: an empty accelerator is an
    // intentional disabled state, so previews must not show the hotkey as
    // active when the runtime would report it disabled (audit P3).
    let preview_hotkey_ok =
        preview_hotkey_status(settings.enable_global_hotkey, &settings.hotkey_accelerator);
    shared.set_runtime(|r| {
        r.hook_ok = true;
        r.hook_error = None;
        r.hotkey_ok = preview_hotkey_ok;
        r.compositor_active = settings.compositor_pacing;
        // No pacer thread runs in a preview; report the configured mode.
        r.pacer_label = pacer_label(
            settings.compositor_pacing,
            settings.compositor_pacing,
            true,
            preview_refresh_hz,
        );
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
            Some(m) => (
                (m.work_x, m.work_y, m.work_width_px, m.work_height_px),
                m.dpi.max(96),
            ),
            None => ((0, 0, 1920, 1040), 96),
        };
        UiRequest::ShowTray {
            cursor: (cx, cy),
            work,
            dpi,
        }
    } else {
        UiRequest::ShowSettings
    };
    shared.request_ui(request);
    paths.log("ui-only preview start");
    let ok = crate::ui::run(shared);
    if ok {
        paths.log("ui-only preview exit");
    } else {
        paths.log("ui-only preview exit: eframe failed");
    }
    // Persist the preview start/exit lines before returning to `main`.
    crate::config::flush_log();
    if ok {
        0
    } else {
        1
    }
}

/// On-demand UI child process spawned by the tray runtime. Runs eframe on the
/// process main thread; exits when the window closes so all UI/GL memory is
/// returned to the OS. Exits 1 when eframe fails to start/run (the runtime logs
/// the non-success exit status instead of treating it as a clean close).
pub(super) fn run_ui_child(args: Args) -> i32 {
    let paths = AppPaths::resolve(args.config_dir.as_deref());
    if let Err(err) = paths.ensure_dirs() {
        config::report_startup_error(&paths, &format!("cannot create config directory: {err}"));
        return 1;
    }
    // Wake events include the runtime's per-launch cookie in their names so a
    // pre-created deterministic event cannot be used to busy-spin the runtime
    // or this child. The runtime writes `runtime-cookie` before spawning the
    // child; if it is unreadable the child falls back to cookie 0 and relies on
    // its 1 s idle file poll / the runtime's 300 ms poll (no wake events).
    let wake_cookie = config::read_runtime_cookie(&paths).unwrap_or(0);
    // Open the named UI wake event before reading the runtime snapshot so a
    // signal sent while we start up is remembered (auto-reset events stay
    // signaled until consumed) and wakes the first frame.
    let ui_wake = super::wake::open_wake_or_log(
        &config::ui_wake_event_name(&paths.config_dir, wake_cookie),
        &paths,
        "ui child: ui",
        "relying on 1 s idle file poll",
    );
    // Open the runtime's main wake event under the same process-wide slot so
    // `platform::signal_main_wake()` calls from this child (settings save,
    // quit) signal the runtime's named event across processes.
    let main_wake = super::wake::open_wake_or_log(
        &config::main_wake_event_name(&paths.config_dir, wake_cookie),
        &paths,
        "ui child: main",
        "runtime relies on 300 ms file poll",
    );
    platform::set_main_wake(main_wake);
    let (shared, _loaded) = load_shared(&paths, &args);
    if let Some(event) = ui_wake {
        spawn_ui_wake_waiter(event, shared.clone());
    }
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
    // Flipped once the UI loop and its final log flush have finished so the
    // parent-gone watchdog lets the normal exit path complete instead of
    // force-exiting mid-save (audit P2-12).
    let ui_exited = Arc::new(AtomicBool::new(false));
    // Per-cookie closing marker: the runtime passes the file name when it
    // spawns us; derive it from the wake cookie as a fallback for older
    // runtimes. The watchdog treats its presence like the released parent
    // lock so a graceful close/save still happens when the lock sentinel was
    // unavailable.
    let closing_marker = args
        .ui_closing
        .clone()
        .map(|name| paths.config_dir.join(name));
    let fallback_closing_marker = config::ui_closing_marker_name(wake_cookie);
    let closing_marker_path =
        closing_marker.unwrap_or_else(|| paths.config_dir.join(fallback_closing_marker));
    if let Some(parent_pid) = args.parent_pid {
        spawn_parent_watchdog(
            parent_pid,
            args.parent_lock.clone(),
            Some(closing_marker_path),
            paths.config_dir.clone(),
            shared.clone(),
            ui_exited.clone(),
        );
    }
    // A panic inside the eframe UI loop must still be logged/flushed and exit
    // with a failure status instead of unwinding the thread silently.
    let ui_result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        crate::ui::run_client(shared)
    }));
    let ok = match ui_result {
        Ok(ok) => ok,
        Err(payload) => {
            paths.log(&format!(
                "ui child panicked: {}",
                super::panic_message(payload.as_ref())
            ));
            false
        }
    };
    if ok {
        paths.log("ui child exited (status: ok)");
    } else {
        paths.log("ui child exited (status: error; eframe failed or panicked)");
    }
    // The UI child is a short-lived process: flush the batch logger ("ui: start",
    // "ui: close_requested", "ui: run_native returned …", "ui child exited")
    // so those lines are on disk before the process exits.
    crate::config::flush_log();
    ui_exited.store(true, Ordering::Release);
    if ok {
        0
    } else {
        1
    }
}

/// Daemon thread in the UI child: blocks on the named UI wake event and asks
/// the frame loop to repaint on every signal from the runtime (snapshot change
/// or forwarded request). The thread lives until the process exits; the
/// `wake_ui` repaint is backed by `Shared::take_wake_pending` so the frame
/// also bypasses the file-poll gate (checks run at most every 220 ms).
fn spawn_ui_wake_waiter(event: platform::WakeEvent, shared: Arc<Shared>) {
    let _ = std::thread::Builder::new()
        .name("smoothscroll-ui-wake".to_owned())
        .spawn(move || loop {
            if event.wait(1000) {
                shared.wake_ui();
            }
        });
}

/// True when the parent runtime no longer holds its `runtime-parent-*.lock`
/// liveness sentinel (the runtime holds an exclusive byte-range lock on it for
/// its whole lifetime; a hard kill/crash releases that lock even though the
/// file stays behind). The watchdog therefore no longer depends on the parent
/// PID alone: a PID reused by an unrelated process cannot keep an orphaned UI
/// child alive next to a new runtime. If the sentinel is held (the normal
/// live-parent case) or cannot be opened, this returns `false` (keep running).
pub(super) fn parent_liveness_lock_released(lock_path: &Path) -> bool {
    platform::acquire_file_lock(lock_path, Duration::ZERO).is_some()
}

/// True when a `second-instance.json` request file is stale: older than
/// [`SECOND_INSTANCE_REQUEST_MAX_AGE`] (e.g. left behind by a second launch
/// whose runtime quit/crashed before consuming it), or when its mtime is in
/// the future (coarse clock skew: never treat as stale).
pub(super) fn second_instance_request_is_stale(modified: SystemTime, now: SystemTime) -> bool {
    now.duration_since(modified)
        .is_ok_and(|age| age > SECOND_INSTANCE_REQUEST_MAX_AGE)
}

/// Staleness decision for a second-launch request that has already been
/// atomically claimed (`SecondInstanceRequest::claim_with_mtime`): a missing
/// mtime is treated as fresh (claim and honour it), stale only when the claimed
/// copy is older than [`SECOND_INSTANCE_REQUEST_MAX_AGE`], and a future mtime
/// (coarse clock skew) is never stale (audit P3 TOCTOU).
pub(super) fn claimed_second_instance_is_stale(
    modified: Option<SystemTime>,
    now: SystemTime,
) -> bool {
    modified.is_some_and(|modified| second_instance_request_is_stale(modified, now))
}

/// Re-queue a request that was pending while the previous UI child exited so
/// the freshly spawned child applies it: write it back to `ui-request.json`
/// (the child claims the one-shot file on its next poll). Returns false when
/// nothing was pending or the write failed. Kept as a file-level helper so
/// tests can lock the "claim before clearing the snapshot, re-write after
/// spawn" protocol (audit P3: this request used to be dropped).
pub(super) fn rewrite_pending_ui_request(path: &Path, pending: Option<UiRequestFile>) -> bool {
    pending.is_some_and(|mut file| {
        // Give the rewritten pending request a fresh nonce so a retained
        // fallback copy of the earlier write is not treated as a duplicate.
        file.reseed_nonce();
        file.write(path)
    })
}

/// How long the parent-gone watchdog lets the normal close/save path finish
/// after asking the window to close, before forcing exit with a failure status
/// (audit P2-12). The close-time save is bounded (3 attempts with a 250 ms lock
/// wait each, 120 ms gaps and rename retries) plus a 1.5 s log flush, so 8 s
/// leaves ample margin without hanging an orphaned window forever.
pub(super) const WATCHDOG_GRACE_MAX: Duration = Duration::from_secs(8);
/// Poll interval of the watchdog's close-grace loop.
const WATCHDOG_GRACE_POLL: Duration = Duration::from_millis(100);
/// Parent-liveness probe interval of the watchdog. Kept short so a runtime that
/// releases its parent-liveness lock during shutdown gets the child's
/// close/save path started promptly: cleanup waits only
/// `UI_GRACEFUL_CLOSE_WAIT` (5 s) for the child before force-killing it
/// (audit R-7). The probe is a single open + no-wait exclusive lock on a
/// sentinel file, so 4 probes/s are negligible.
pub(super) const WATCHDOG_PARENT_POLL: Duration = Duration::from_millis(250);

/// Outcome of one watchdog grace-poll tick after the parent runtime is gone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum WatchdogDecision {
    /// The UI loop is still closing/flushing; keep waiting.
    KeepWaiting,
    /// The UI loop and its final flush finished; the normal exit path takes
    /// over (the watchdog must not force-exit).
    UiExited,
    /// The grace budget expired while the UI is still alive; force exit(1).
    ForceExit,
}

/// Pure grace-policy helper for [`spawn_parent_watchdog`] (audit P2-12):
/// never force-exit while the UI close/save path is still running inside the
/// grace budget; stand down once the UI main loop has exited; only after the
/// budget expires force a failure exit.
pub(super) fn parent_gone_watchdog_step(
    ui_exited: bool,
    waited: Duration,
    max_wait: Duration,
) -> WatchdogDecision {
    if ui_exited {
        WatchdogDecision::UiExited
    } else if waited >= max_wait {
        WatchdogDecision::ForceExit
    } else {
        WatchdogDecision::KeepWaiting
    }
}

/// Exit the on-demand UI child if the tray runtime that spawned it disappears
/// without running cleanup (crash/Task Manager/Stop-Process), so a settings
/// window is never orphaned and left saving settings next to a new runtime.
///
/// Preferred identity is the runtime's parent-liveness lock (`parent_lock`,
/// the `runtime-parent-<cookie>.lock` sentinel name): it is impossible to
/// confuse with an unrelated process that recycled `parent_pid`. Only when the
/// runtime could not create the lock (no `--parent-lock` arg, e.g. an older
/// runtime) does the watchdog fall back to the PID liveness check.
fn spawn_parent_watchdog(
    parent_pid: u32,
    parent_lock: Option<String>,
    closing_marker: Option<std::path::PathBuf>,
    config_dir: std::path::PathBuf,
    shared: Arc<Shared>,
    ui_exited: Arc<AtomicBool>,
) {
    let _ = std::thread::Builder::new()
        .name("smoothscroll-ui-watchdog".to_owned())
        .spawn(move || loop {
            std::thread::sleep(WATCHDOG_PARENT_POLL);
            let closing_requested = closing_marker.as_ref().is_some_and(|path| path.is_file());
            let parent_gone = match &parent_lock {
                Some(name) => parent_liveness_lock_released(&config_dir.join(name)),
                None => !platform::process_alive(parent_pid),
            };
            if !parent_gone && !closing_requested {
                continue;
            }
            let reason = if closing_requested {
                "closing marker requested"
            } else if parent_lock.is_some() {
                "liveness lock released"
            } else {
                "process no longer alive"
            };
            shared.log(&format!(
                "ui child: parent runtime pid={parent_pid} is closing/gone ({reason}); closing"
            ));
            shared.request_ui_close();
            // Give the normal close path (close_requested →
            // flush_client_save_before_exit → final log flush → normal exit)
            // time to finish: a hard exit mid-save would drop edits and hide the
            // failure behind status 0. Poll the UI-exited flag; only force a
            // failure exit after the grace budget (audit P2-12).
            let wait_start = Instant::now();
            loop {
                std::thread::sleep(WATCHDOG_GRACE_POLL);
                // Repeat the close request every grace tick: the first one is a
                // no-op when the UI context does not exist yet (`ui_ctx` is set
                // only after eframe created the window/GL context), e.g. when
                // the parent died while the child was still starting up. Once
                // the context appears, the next request closes the window and
                // the normal save/flush path runs; duplicates while the window
                // is already closing are harmless (audit R-6).
                shared.request_ui_close();
                match parent_gone_watchdog_step(
                    ui_exited.load(Ordering::Acquire),
                    wait_start.elapsed(),
                    WATCHDOG_GRACE_MAX,
                ) {
                    WatchdogDecision::KeepWaiting => continue,
                    WatchdogDecision::UiExited => return,
                    WatchdogDecision::ForceExit => {
                        shared.log(&format!(
                            "ui child: parent runtime gone and UI did not exit within {} ms; forcing exit (status 1)",
                            WATCHDOG_GRACE_MAX.as_millis()
                        ));
                        // The UI thread may never return to flush; persist this
                        // line now, then fail hard so the forced exit is visible
                        // in the exit status instead of looking clean.
                        crate::config::flush_log();
                        std::process::exit(1);
                    }
                }
            }
        });
}

impl Runtime {
    /// Log a UI child exit with its status, distinguishing a clean close from
    /// a failure (e.g. eframe returned an error → child exits 1).
    fn log_ui_child_exit(&self, status: &std::process::ExitStatus) {
        if status.success() {
            self.paths.log(&format!("ui child exited ({status})"));
        } else {
            self.paths
                .log(&format!("ui child exited with failure ({status})"));
        }
    }

    pub(super) fn poll_ui_child(&mut self) {
        if let Some(child) = self.ui_child.as_mut() {
            match child.try_wait() {
                Ok(Some(status)) => {
                    self.log_ui_child_exit(&status);
                    self.ui_child = None;
                    self.ui_child_pid.store(0, Ordering::Release);
                    // A request forwarded while the child was exiting must not
                    // be lost: claim it before clearing the snapshot, then
                    // reopen with the same action/options.
                    let pending = crate::shared::UiRequestFile::claim(&self.paths.ui_request);
                    self.clear_runtime_snapshot();
                    if let Some(file) = pending {
                        let (req, options) = file.into_parts();
                        self.paths
                            .log("ui child exited with a pending forwarded request; reopening");
                        self.open_ui_with(req, &options);
                    }
                }
                Ok(None) => {}
                Err(err) => {
                    // Do not silently forget a child that may still be alive:
                    // terminate and reap it; only drop the handle/PID once it
                    // is confirmed gone, otherwise keep tracking it and retry
                    // on the next poll (no second child is spawned meanwhile).
                    let pid = child.id();
                    self.paths.log(&format!(
                        "ui child wait failed: {err}; terminating pid={pid}"
                    ));
                    let _ = child.kill();
                    match child.wait() {
                        Ok(_) => {
                            self.ui_child = None;
                            self.ui_child_pid.store(0, Ordering::Release);
                            // Claim any request forwarded while the child was
                            // exiting BEFORE clearing the snapshot deletes
                            // `ui-request.json`, then reopen it (same protocol
                            // as the normal-exit branch above).
                            let pending = UiRequestFile::claim(&self.paths.ui_request);
                            self.clear_runtime_snapshot();
                            if let Some(file) = pending {
                                let (req, options) = file.into_parts();
                                self.paths.log(
                                    "ui child error path had a pending forwarded request; reopening",
                                );
                                self.open_ui_with(req, &options);
                            }
                        }
                        Err(wait_err) => {
                            self.paths.log(&format!(
                                "ui child pid={pid} could not be reaped after wait error: {wait_err}; keeping handle and retrying"
                            ));
                        }
                    }
                }
            }
        }
    }

    pub(super) fn show_settings(&mut self) {
        self.open_ui(UiRequest::ShowSettings);
    }

    pub(super) fn open_tray_panel(&mut self, click: Option<(i32, i32)>) {
        self.open_tray_panel_with(click, &UiLaunchOptions::default());
    }

    fn open_tray_panel_with(&mut self, click: Option<(i32, i32)>, options: &UiLaunchOptions) {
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
        self.open_ui_with(
            UiRequest::ShowTray {
                cursor: (cx, cy),
                work,
                dpi,
            },
            options,
        );
    }

    /// Consume a one-shot second-launch request (`second-instance.json`) and
    /// open/forward the requested UI. Called on every main-loop iteration, so
    /// the forwarded flags (`--tab`/`--tray-panel`/`--topmost`/`--no-auto-close`/
    /// `--scroll`) reach the UI even when the tray host or cookie is not ready.
    pub(super) fn poll_second_instance_request(&mut self) {
        // Record when the runtime last polled for second-launch requests:
        // cleanup only deletes requests proven to predate this poll (and its
        // shutting-down marker), so a request from a launch responding to our
        // shutdown is kept (audit R-3).
        self.last_second_instance_poll = Some(SystemTime::now());
        let path = self.paths.second_instance_request.clone();
        if !path.is_file() {
            return;
        }
        // Claim first (atomic rename -> read -> remove), then judge staleness
        // on the claimed copy's mtime. Never read the original path's metadata
        // and remove it afterwards: a fresh request atomically replacing a stale
        // file in between would be deleted (audit P3 TOCTOU). A request written
        // to the original path while we claim survives for the next poll. A
        // stale request left by a crashed/quit runtime is discarded only after
        // it has been claimed (removed from the original path).
        let Some((request, modified)) = SecondInstanceRequest::claim_with_mtime(&path) else {
            // `None` covers: no request, a stale/consumed copy, a request the
            // read-only rename-failure fallback already delivered/retained, or
            // a retained unparsable file (the fallback logs that once and
            // bounds parse retries, audit R-9); nothing to apply here.
            return;
        };
        if claimed_second_instance_is_stale(modified, SystemTime::now()) {
            self.paths
                .log("second launch: discarded stale request file");
            return;
        }
        self.paths
            .log("second launch: request applied from a second instance");
        let options = request.options();
        if request.tray_panel {
            self.open_tray_panel_with(None, &options);
        } else {
            self.open_ui_with(UiRequest::ShowSettings, &options);
        }
    }

    /// Spawn the on-demand UI child process, or forward the request to the
    /// existing child so it can switch/focus instead of silently dropping it.
    pub(super) fn open_ui(&mut self, request: UiRequest) {
        self.open_ui_with(request, &UiLaunchOptions::default());
    }

    /// Like [`Self::open_ui`], with launch/navigation options forwarded from a
    /// second launch (or defaults for tray/hotkey activation). Options are
    /// resolved for this one open only (one-shot startup options are consumed):
    /// a new child gets them as spawn args and an already-open child gets them
    /// in `ui-request.json`. Nothing is stored in runtime-lifetime state, so
    /// `--tab`/`--scroll`/`--topmost`/`--no-auto-close` can never stick to a
    /// later tray open (audit P2-7).
    pub(super) fn open_ui_with(&mut self, request: UiRequest, options: &UiLaunchOptions) {
        // Remember one-shot startup launch options so a failed UI-child spawn
        // can restore them instead of consuming them for a window that never
        // opened.
        let pending_launch_before = self.pending_launch.clone();
        let effective = UiLaunchOptions::resolve(&mut self.pending_launch, options);
        // A forwarded request that was waiting in `ui-request.json` while the
        // previous child was exiting is claimed before the snapshot is cleared
        // and re-written for the newly spawned child below (audit P3).
        let mut pending_after_spawn: Option<UiRequestFile> = None;
        // Refresh the snapshot before spawning so the child's first
        // `ui-runtime.json` read already has the current app/monitor and
        // reduced-motion state (periodic foreground polling is UI-gated).
        self.poll_foreground();
        if let Some(child) = self.ui_child.as_mut() {
            match child.try_wait() {
                Ok(None) => {
                    // A UI window is already open: hand the request to it via
                    // `ui-request.json` so second-instance activation and tray
                    // clicks focus/switch the existing window.
                    platform::allow_any_foreground();
                    let forwarded = UiRequestFile::from_request_with_options(&request, &effective)
                        .write(&self.paths.ui_request);
                    if forwarded {
                        self.paths.log(&format!(
                            "ui request forwarded to existing child pid={}",
                            child.id()
                        ));
                    } else {
                        self.paths
                            .log("failed to forward ui request to existing child");
                    }
                    // Wake the child so it applies `ui-request.json` on its
                    // next frame; its 1 s idle poll remains the fallback.
                    if forwarded {
                        self.signal_ui_wake();
                    }
                    return;
                }
                Ok(Some(status)) => {
                    self.log_ui_child_exit(&status);
                    self.ui_child = None;
                    self.ui_child_pid.store(0, Ordering::Release);
                    // Claim a request forwarded while the old child was exiting
                    // BEFORE `clear_runtime_snapshot` deletes `ui-request.json`,
                    // so it can be handed to the new child instead of dropped.
                    pending_after_spawn = UiRequestFile::claim(&self.paths.ui_request);
                    self.clear_runtime_snapshot();
                }
                Err(err) => {
                    // Same as `poll_ui_child`: terminate/reap before dropping
                    // the handle; if it cannot be reaped keep tracking it and
                    // do not spawn a second child alongside a live one.
                    let pid = child.id();
                    self.paths.log(&format!(
                        "ui child wait failed before forwarding: {err}; terminating pid={pid}"
                    ));
                    let _ = child.kill();
                    if child.wait().is_ok() {
                        self.ui_child = None;
                        self.ui_child_pid.store(0, Ordering::Release);
                        pending_after_spawn = UiRequestFile::claim(&self.paths.ui_request);
                        self.clear_runtime_snapshot();
                    } else {
                        self.paths.log(&format!(
                            "ui child pid={pid} could not be reaped; keeping handle and retrying"
                        ));
                        self.pending_launch = pending_launch_before;
                        return;
                    }
                }
            }
        }
        let Ok(exe) = std::env::current_exe() else {
            self.paths.log("cannot resolve current exe for UI child");
            self.pending_launch = pending_launch_before;
            let _ = rewrite_pending_ui_request(&self.paths.ui_request, pending_after_spawn);
            return;
        };
        // Let the freshly spawned UI child call SetForegroundWindow even
        // though this runtime process may not currently own the foreground.
        platform::allow_any_foreground();
        // Drop any stale request from a previous UI session before spawning;
        // the child applies only requests written after this point.
        let _ = std::fs::remove_file(&self.paths.ui_request);
        let mut cmd = std::process::Command::new(exe);
        cmd.arg("--ui-child")
            .arg("--config-dir")
            .arg(&self.paths.config_dir)
            .arg("--parent-pid")
            .arg(std::process::id().to_string());
        if let Some(lock_file) = &self.parent_lock_file {
            // Parent-liveness sentinel name: the child watchdog watches the
            // lock (not just the PID) so PID reuse cannot orphan it.
            cmd.arg("--parent-lock").arg(lock_file);
        }
        // Per-cookie close marker: lets the child watchdog run the graceful
        // close/save path even if the parent-liveness lock was unavailable.
        cmd.arg("--ui-closing")
            .arg(config::ui_closing_marker_name(self.cookie));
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
        // Per-request spawn args (one-shot startup options + this request):
        // `--tab` is always passed; `--topmost`, `--no-auto-close` and
        // `--scroll` only when this open asked for them (audit P2-7).
        cmd.args(effective.spawn_args());
        match cmd.spawn() {
            Ok(child) => {
                let pid = child.id();
                self.paths.log(&format!("ui child spawned pid={pid}"));
                self.ui_child_pid.store(pid, Ordering::Release);
                self.ui_child = Some(child);
                self.write_runtime_snapshot();
                // Deliver the request that was pending while the previous child
                // exited to the newly spawned child (write ui-request.json and
                // wake it) instead of dropping it (audit P3).
                if rewrite_pending_ui_request(&self.paths.ui_request, pending_after_spawn) {
                    self.paths.log(
                        "ui request forwarded to newly spawned child (was pending while previous child exited)",
                    );
                    self.signal_ui_wake();
                }
            }
            Err(err) => {
                self.paths.log(&format!("failed to spawn UI child: {err}"));
                // Restore one-shot startup launch options and preserve the
                // pending forwarded request instead of dropping them for a
                // spawn that never happened.
                self.pending_launch = pending_launch_before;
                let had_pending = pending_after_spawn.is_some();
                let preserved =
                    rewrite_pending_ui_request(&self.paths.ui_request, pending_after_spawn);
                if had_pending && !preserved {
                    self.paths.log(
                        "pending forwarded ui request could not be preserved after ui child spawn failure",
                    );
                } else if preserved {
                    self.paths
                        .log("pending forwarded ui request preserved after ui child spawn failure");
                }
                self.ui_child_pid.store(0, Ordering::Release);
            }
        }
    }
}
