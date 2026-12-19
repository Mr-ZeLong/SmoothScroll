//! On-demand UI child process: preview (`--ui-only`), spawn/forward/watchdog and
//! the in-process UI-child lifecycle methods on [`Runtime`].

use crate::shared::{RuntimeFile, UiRequest, UiRequestFile};

use super::pacer::pacer_label;
use super::snapshot::apply_runtime_file;
use super::*;

/// In-process UI preview for screenshots/tests: no hook, tray, hotkey or
/// child process; runtime status is reported from the configured settings.
pub(super) fn run_ui_only(args: Args) -> i32 {
    let paths = AppPaths::resolve(args.config_dir.as_deref());
    let _ = paths.ensure_dirs();
    let (shared, _loaded) = load_shared(&paths, &args);
    let settings = shared.settings();
    let preview_refresh_hz = if settings.compositor_pacing {
        platform::primary_refresh_hz()
    } else {
        platform::cursor_refresh_hz()
    }
    .clamp(30, 240);
    shared.set_runtime(|r| {
        r.hook_ok = true;
        r.hook_error = None;
        r.hotkey_ok = settings.enable_global_hotkey;
        r.compositor_active = settings.compositor_pacing;
        r.pacer_label = pacer_label(settings.compositor_pacing, preview_refresh_hz);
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
    crate::ui::run(shared);
    paths.log("ui-only preview exit");
    // Persist the preview start/exit lines before returning to `main`.
    crate::config::flush_log();
    0
}

/// On-demand UI child process spawned by the tray runtime. Runs eframe on the
/// process main thread; exits when the window closes so all UI/GL memory is
/// returned to the OS.
pub(super) fn run_ui_child(args: Args) -> i32 {
    let paths = AppPaths::resolve(args.config_dir.as_deref());
    let _ = paths.ensure_dirs();
    // Open the named UI wake event before reading the runtime snapshot so a
    // signal sent while we start up is remembered (auto-reset events stay
    // signaled until consumed) and wakes the first frame.
    let ui_wake =
        platform::WakeEvent::open_or_create(&config::ui_wake_event_name(&paths.config_dir));
    if ui_wake.is_none() {
        paths.log("ui child: ui wake event unavailable; relying on 1 s idle file poll");
    }
    // Open the runtime's main wake event under the same process-wide slot so
    // `platform::signal_main_wake()` calls from this child (settings save,
    // stats reset, quit) signal the runtime's named event across processes.
    let main_wake =
        platform::WakeEvent::open_or_create(&config::main_wake_event_name(&paths.config_dir));
    if main_wake.is_none() {
        paths.log("ui child: main wake event unavailable; runtime relies on 300 ms file poll");
    }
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
    if let Some(parent_pid) = args.parent_pid {
        spawn_parent_watchdog(parent_pid, shared.clone());
    }
    crate::ui::run_client(shared);
    paths.log("ui child exited");
    // The UI child is a short-lived process: flush the batch logger ("ui: start",
    // "ui: close_requested", "ui: run_native returned …", "ui child exited")
    // so those lines are on disk before the process exits.
    crate::config::flush_log();
    0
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

/// Exit the on-demand UI child if the tray runtime that spawned it disappears
/// without running cleanup (crash/Task Manager/Stop-Process), so a settings
/// window is never orphaned and left saving settings next to a new runtime.
fn spawn_parent_watchdog(parent_pid: u32, shared: Arc<Shared>) {
    let _ = std::thread::Builder::new()
        .name("smoothscroll-ui-watchdog".to_owned())
        .spawn(move || loop {
            std::thread::sleep(Duration::from_millis(500));
            if platform::process_alive(parent_pid) {
                continue;
            }
            shared.log(&format!(
                "ui child: parent runtime pid={parent_pid} is gone; closing"
            ));
            shared.request_ui_close();
            // Give the normal close path (flush + exit) a moment; if the UI
            // thread is stuck (e.g. GL/event-loop failure), exit hard.
            std::thread::sleep(Duration::from_millis(1500));
            // The UI thread may never return to flush; persist this line now.
            crate::config::flush_log();
            std::process::exit(0);
        });
}

impl Runtime {
    pub(super) fn poll_ui_child(&mut self) {
        if let Some(child) = self.ui_child.as_mut() {
            match child.try_wait() {
                Ok(Some(status)) => {
                    self.paths.log(&format!("ui child exited ({status})"));
                    self.ui_child = None;
                    self.ui_child_pid.store(0, Ordering::Release);
                    self.clear_runtime_snapshot();
                }
                Ok(None) => {}
                Err(err) => {
                    self.paths.log(&format!("ui child wait failed: {err}"));
                    self.ui_child = None;
                    self.ui_child_pid.store(0, Ordering::Release);
                    self.clear_runtime_snapshot();
                }
            }
        }
    }

    pub(super) fn show_settings(&mut self) {
        self.open_ui(UiRequest::ShowSettings);
    }

    pub(super) fn open_tray_panel(&mut self, click: Option<(i32, i32)>) {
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
    pub(super) fn open_ui(&mut self, request: UiRequest) {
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
                    let forwarded =
                        UiRequestFile::from_request(&request).write(&self.paths.ui_request);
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
                    self.paths.log(&format!("ui child exited ({status})"));
                    self.ui_child = None;
                    self.ui_child_pid.store(0, Ordering::Release);
                    self.clear_runtime_snapshot();
                }
                Err(_) => {
                    self.ui_child = None;
                    self.ui_child_pid.store(0, Ordering::Release);
                    self.clear_runtime_snapshot();
                }
            }
        }
        let Ok(exe) = std::env::current_exe() else {
            self.paths.log("cannot resolve current exe for UI child");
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
            // Propagate navigation/screenshot args so `--tab` and `--scroll`
            // work with the real on-demand UI child (which starts with argv
            // containing only what we pass here).
            cmd.arg("--tab").arg(inner.active_tab.id());
            let scroll = inner.initial_scroll;
            drop(inner);
            if scroll > 0.0 {
                cmd.arg("--scroll").arg(scroll.to_string());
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
}
