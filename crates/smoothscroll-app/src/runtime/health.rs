//! Hook/session health watchdog, display-refresh tracking and foreground /
//! reduce-motion polling.

use super::*;

/// Outcome of comparing one health-tick sample of physical mouse Raw Input
/// activity with low-level hook callbacks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum RawHookStatus {
    /// Hook callbacks arrived for the physical input, or no physical mouse
    /// input was seen: nothing to do.
    Healthy,
    /// Physical Raw Input advanced while hook callbacks did not. The hook
    /// callback for the same event can still be pending on the hook thread
    /// (Raw Input and `WH_MOUSE_LL` are delivered independently), so wait for
    /// the next health tick before reinstalling.
    Suspect,
    /// The previous tick was [`RawHookStatus::Suspect`] and the hook callback
    /// count still has not advanced: the OS silently removed the hook.
    Reinstall,
}

/// Two-tick detector for a silently removed low-level hook that needs **no
/// synthetic input**.
///
/// Physical mouse Raw Input events (`raw_mouse_activity_count`: movement,
/// buttons, wheel) reach our hidden Raw Input sink independently of
/// `WH_MOUSE_LL`. If Raw Input advances while `hook_event_count` stays put,
/// either the hook callback for that event is still in flight (a one-tick
/// ordering race; the next tick sees the hook count advance and clears it) or
/// the hook was removed (the next tick reinstalls it). Injected `SendInput`
/// output has a NULL Raw Input `hDevice` and never advances the Raw Input
/// counter, so our own wheel frames cannot mask a dead hook.
#[derive(Clone, Copy, Debug)]
pub(super) struct RawHookTracker {
    last_raw: u64,
    last_hook: u64,
    suspect: bool,
}

impl RawHookTracker {
    pub(super) fn new(raw: u64, hook: u64) -> Self {
        Self {
            last_raw: raw,
            last_hook: hook,
            suspect: false,
        }
    }

    /// Re-baseline after installing/reinstalling the hook.
    pub(super) fn reset(&mut self, raw: u64, hook: u64) {
        *self = Self::new(raw, hook);
    }

    /// Feed one health-tick sample (`raw` = physical Raw Input events, `hook`
    /// = low-level hook callbacks; both process-wide monotonic counters).
    pub(super) fn observe(&mut self, raw: u64, hook: u64) -> RawHookStatus {
        let raw_advanced = raw != self.last_raw;
        let hook_advanced = hook != self.last_hook;
        let status = if self.suspect {
            self.suspect = false;
            if hook_advanced {
                // Caught up: the earlier Raw Input event did reach the hook, so
                // the previous tick only raced the Raw Input/hook delivery.
                RawHookStatus::Healthy
            } else {
                RawHookStatus::Reinstall
            }
        } else if raw_advanced && !hook_advanced {
            self.suspect = true;
            RawHookStatus::Suspect
        } else {
            RawHookStatus::Healthy
        };
        self.last_raw = raw;
        self.last_hook = hook;
        status
    }
}

/// Whether hook-liveness detection must pause for the current foreground
/// window. UIPI keeps `WH_MOUSE_LL` from receiving input aimed at a
/// higher-integrity (elevated) window while Raw Input and the cursor still
/// move; an unresolved foreground (secure desktop / transition) has an
/// unknown integrity level and is likewise not evidence of a dead hook.
pub(super) fn hook_liveness_paused(foreground_elevated: bool, foreground_known: bool) -> bool {
    foreground_elevated || !foreground_known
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
            | "logonui.exe"
    )
}

/// Foreground process names shown on the Windows lock screen / secure desktop.
/// While one is foreground our low-level hook does not receive user events.
fn is_lock_screen_process(process_name: &str) -> bool {
    matches!(
        process_name.to_ascii_lowercase().as_str(),
        "lockapp.exe" | "logonui.exe"
    )
}

/// Whether the cached foreground resolution may be reused: the foreground
/// HWND is non-zero, unchanged, and the cached resolution is younger than
/// [`FOREGROUND_CACHE_TTL`]. An unknown HWND (0) or a changed HWND (app switch,
/// lock screen, UAC/secure desktop) always forces a full `foreground_app()`
/// resolution.
pub(super) fn foreground_cache_fresh(hwnd: isize, last_hwnd: isize, elapsed: Duration) -> bool {
    hwnd != 0 && hwnd == last_hwnd && elapsed < FOREGROUND_CACHE_TTL
}

/// True when `target_pid` belongs to this runtime or to the on-demand UI child
/// that runs the same executable in a separate process. A zero `ui_child_pid`
/// means "no live UI child" and never matches anything.
pub(super) fn is_own_window_pid(target_pid: u32, own_pid: u32, ui_child_pid: u32) -> bool {
    target_pid == own_pid || (ui_child_pid != 0 && target_pid == ui_child_pid)
}

/// True when the engine worker thread has finished unexpectedly. The engine
/// only exits on `EngineMsg::Stop` (sent by `cleanup`, which then joins the
/// handle), so a finished handle observed on a health tick means the worker
/// panicked or otherwise exited while the runtime is still running.
pub(super) fn engine_thread_needs_restart(handle: Option<&JoinHandle<()>>) -> bool {
    handle.is_some_and(|handle| handle.is_finished())
}

impl Runtime {
    /// Detect a dead engine worker and restart it (plus reinstall the hook so
    /// its captured sender points at the new channel). Without this a worker
    /// panic closes the wheel channel: the hook then passes every wheel
    /// through (no smoothing) until the app restarts.
    pub(super) fn check_engine_thread_health(&mut self) {
        if !engine_thread_needs_restart(self.engine_thread.as_ref()) {
            return;
        }
        self.paths
            .log("engine worker thread exited unexpectedly; restarting engine and hook");
        if self.wheel_tx.is_none() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        self.active.store(false, Ordering::Release);
        self.wheel_tx = Some(tx);
        self.engine_thread = Some(spawn_engine_worker(
            self.shared.clone(),
            rx,
            self.active.clone(),
            self.wake.clone(),
        ));
        self.install_hook("engine restart");
    }

    /// Publish the pacer's actual state (compositor vs timer fallback, running
    /// vs not) on every health tick and retry a dead/never-started pacer with
    /// a cooldown. Without the retry, an initial pacer spawn failure (e.g.
    /// event creation or thread spawn failure) left smoothing stalled until a
    /// display change, unlock or settings toggle restarted it.
    pub(super) fn check_pacer_health(&mut self) {
        if self.wheel_tx.is_none() {
            return;
        }
        let running = self.pacer.as_ref().is_some_and(|p| p.is_running());
        let actual_compositor = self
            .pacer
            .as_ref()
            .is_some_and(|p| p.is_compositor_active());
        self.publish_pacer_status(running, actual_compositor);
        if !running && self.pacer_last_retry.elapsed() >= PACER_RETRY_INTERVAL {
            self.pacer_last_retry = Instant::now();
            let compositor = self.pacer_compositor;
            self.paths.log("pacer not running; retrying pacer start");
            self.start_pacer(compositor);
        }
    }

    /// Retry a failed global-hotkey registration on the health tick with
    /// backoff (any settings reload also retries immediately, since a failed
    /// desired tuple is no longer recorded as applied).
    pub(super) fn check_hotkey_retry(&mut self) {
        let Some(due) = self.hotkey_retry_at else {
            return;
        };
        if self.hotkey.is_none() {
            self.hotkey_retry_at = None;
            return;
        }
        if Instant::now() < due {
            return;
        }
        let settings = self.shared.settings();
        self.apply_hotkey(&settings);
    }

    /// Foreground/current-app poll cadence: 300 ms while a UI child is alive
    /// (its current-app row follows the foreground), 1 s tray-only (only the
    /// OS reduce-motion preference matters then). With no UI child the 1 s
    /// health watchdog is the only foreground consumer; its resolution is
    /// cached across unchanged HWNDs by [`Runtime::refresh_foreground_if_stale`].
    pub(super) fn foreground_poll_interval(&self) -> Duration {
        if self.ui_child.is_some() {
            FOREGROUND_POLL_INTERVAL_UI
        } else {
            REDUCE_MOTION_POLL_INTERVAL_IDLE
        }
    }

    /// Refresh the cached foreground resolution unless it is still fresh.
    /// Full `foreground_app()` (HWND -> PID -> exe/title/UWP) only runs when
    /// the foreground window changed, is unknown (0), or the cache expired;
    /// otherwise the cached app and lock-screen/elevated flags are reused.
    /// Shared by [`Self::poll_foreground_app`] and the 1 Hz health watchdog so
    /// tray-only does not resolve the foreground every second.
    fn refresh_foreground_if_stale(&mut self) {
        let hwnd = platform::foreground_window_hwnd();
        let now = Instant::now();
        let elapsed = now.duration_since(self.last_foreground_resolve);
        if foreground_cache_fresh(hwnd, self.last_foreground_hwnd, elapsed) {
            return;
        }
        let app = platform::foreground_app();
        self.last_foreground_hwnd = hwnd;
        self.last_foreground_resolve = now;
        self.foreground_locked = app
            .as_ref()
            .is_some_and(|app| is_lock_screen_process(&app.process_name));
        self.foreground_elevated = app.as_ref().is_some_and(|app| app.is_elevated);
        self.foreground_app = app;
    }

    /// Once-per-second hook health / session-lock watchdog.
    ///
    /// `hook_event_count()` advances on every WH_MOUSE_LL callback (all mouse
    /// events). If the cursor moved since the previous check but the counter is
    /// unchanged for two consecutive checks, or physical mouse Raw Input
    /// advanced without any hook callback (a wheel-only scroll with no cursor
    /// movement; confirmed on the following tick to allow for Raw
    /// Input/hook delivery ordering), the OS silently dropped our hook: stop
    /// the old hook thread (it is still alive) and reinstall. No synthetic
    /// input is injected. Detection is paused while the session is locked
    /// (`LockApp.exe`/`LogonUI.exe` foreground) or the foreground window is
    /// elevated: UIPI keeps `WH_MOUSE_LL` from receiving input aimed at a
    /// higher-integrity window while Raw Input and the cursor still move. On
    /// unlock both hook and pacer are refreshed.
    pub(super) fn check_hook_and_session_health(&mut self) {
        // Engine/pacer/hotkey liveness and retries are independent of the hook
        // and session-lock state, so run them before any liveness early return.
        self.check_engine_thread_health();
        self.check_pacer_health();
        self.check_hotkey_retry();
        // Cached foreground resolution: reuses the last app while the
        // foreground HWND is unchanged, so tray-only does not pay the full
        // version/UWP resolution every second. A lock screen / secure desktop
        // changes the foreground HWND (or yields 0) and resolves immediately.
        self.refresh_foreground_if_stale();
        let locked = self.foreground_locked;
        if locked != self.session_locked {
            self.session_locked = locked;
            if locked {
                self.paths
                    .log("session locked; pausing hook health checks until unlock");
                self.hook_stall_checks = 0;
            } else {
                self.refresh_hook_and_pacer("session unlocked");
                return;
            }
        }
        if self.session_locked {
            return;
        }
        if self.hook.is_none() {
            if self.hook_last_install.elapsed() >= HOOK_MISSING_RETRY {
                self.paths
                    .log("hook health: hook missing; retrying install");
                self.install_hook("retry");
            }
            return;
        }
        let count = platform::hook_event_count();
        let cursor = platform::cursor_position();
        // UIPI / unresolved foreground: not evidence of a dead hook. Keep
        // every baseline current so focus returning to a normal window starts
        // clean.
        let liveness_blocked =
            hook_liveness_paused(self.foreground_elevated, self.foreground_app.is_some());
        let was_paused = self.hook_liveness_paused_prev;
        self.hook_liveness_paused_prev = liveness_blocked;
        if liveness_blocked {
            self.last_hook_event_count = count;
            self.last_cursor_pos = cursor;
            self.hook_stall_checks = 0;
            self.raw_hook_liveness
                .reset(platform::raw_mouse_activity_count(), count);
        } else {
            if cursor != self.last_cursor_pos && count == self.last_hook_event_count {
                self.hook_stall_checks = self.hook_stall_checks.saturating_add(1);
            } else {
                self.hook_stall_checks = 0;
            }
            self.last_hook_event_count = count;
            self.last_cursor_pos = cursor;
            if self.hook_stall_checks >= 2 {
                if self.hook_last_reinstall.elapsed() >= HOOK_REINSTALL_COOLDOWN {
                    self.paths.log(&format!(
                        "hook health: cursor moved but hook_event_count stayed {count} for 2 checks; reinstalling hook"
                    ));
                    self.install_hook("stalled");
                    return;
                } else {
                    self.hook_stall_checks = 0;
                }
            }
            // Physical-input liveness check (no synthetic probe): Raw Input
            // keeps arriving even if the OS silently removed WH_MOUSE_LL. A
            // one-tick mismatch is only "suspect" because the Raw Input event
            // and the hook callback for it are delivered independently;
            // reinstall only when the next tick still sees no hook callback.
            let raw = platform::raw_mouse_activity_count();
            if was_paused {
                // First tick after a paused period: raw input and hook
                // callbacks around the pause/resume boundary were deliberately
                // not compared (UIPI freezes the hook while elevated). Only
                // re-baseline; requiring two unblocked ticks avoids a spurious
                // reinstall when leaving an elevated window.
                self.raw_hook_liveness.reset(raw, count);
            } else {
                match self.raw_hook_liveness.observe(raw, count) {
                    RawHookStatus::Healthy | RawHookStatus::Suspect => {}
                    RawHookStatus::Reinstall => {
                        if self.hook_last_reinstall.elapsed() >= HOOK_REINSTALL_COOLDOWN {
                            self.paths.log(&format!(
                                "hook health: physical mouse input was observed but hook_event_count stayed {count}; reinstalling hook"
                            ));
                            self.install_hook("stalled");
                            return;
                        }
                    }
                }
            }
        }
        // Slow-callback telemetry (target resolution + callback > 50 ms).
        let slow = platform::hook_slow_callback_count();
        if slow != self.last_slow_hook_count {
            let delta = slow.saturating_sub(self.last_slow_hook_count);
            self.last_slow_hook_count = slow;
            self.paths.log(&format!(
                "hook health: {delta} slow callback(s) (>50 ms) detected; max={} ms",
                platform::hook_max_callback_ms()
            ));
        }
        let max_ms = platform::hook_max_callback_ms();
        if max_ms > self.last_hook_max_callback_ms {
            self.last_hook_max_callback_ms = max_ms;
            self.paths
                .log(&format!("hook health: new max callback time {max_ms} ms"));
        }
    }

    /// Reinstall the hook and restart the pacer after session unlock / system
    /// resume (the OS may have dropped the low-level hook or changed the
    /// display mode while locked/asleep).
    pub(super) fn refresh_hook_and_pacer(&mut self, reason: &str) {
        self.paths
            .log(&format!("{reason}; refreshing hook and pacer"));
        self.install_hook(reason);
        if self.wheel_tx.is_some() {
            let compositor = self.shared.settings().compositor_pacing;
            self.start_pacer(compositor);
        }
        self.last_hook_event_count = platform::hook_event_count();
        self.last_cursor_pos = platform::cursor_position();
        self.raw_hook_liveness.reset(
            platform::raw_mouse_activity_count(),
            self.last_hook_event_count,
        );
        self.hook_liveness_paused_prev = false;
        self.hook_stall_checks = 0;
        self.last_display_check = Instant::now();
    }

    /// Poll display refresh every ~2 s: timer pacing follows the monitor under
    /// the cursor (`cursor_refresh_hz`), compositor pacing uses the primary
    /// refresh for fallback/label. Restart the pacer when the rate changes.
    pub(super) fn check_display_refresh(&mut self) {
        if self.session_locked || self.wheel_tx.is_none() {
            return;
        }
        let raw_hz = if self.pacer_compositor {
            platform::primary_refresh_hz()
        } else {
            platform::cursor_refresh_hz()
        };
        let hz = raw_hz.clamp(30, 240);
        if hz != self.pacer_refresh_hz {
            self.paths.log(&format!(
                "display refresh changed: {} -> {} Hz ({} mode); restarting pacer",
                self.pacer_refresh_hz,
                hz,
                if self.pacer_compositor {
                    "compositor"
                } else {
                    "timer"
                }
            ));
            let compositor = self.pacer_compositor;
            self.start_pacer(compositor);
        }
    }

    pub(super) fn poll_foreground(&mut self) {
        self.last_foreground_poll = Instant::now();
        self.poll_foreground_app();
        self.poll_reduce_motion();
    }

    /// Resolve the foreground app + monitor into the shared snapshot. Only
    /// needed while a UI child is alive or about to be opened.
    pub(super) fn poll_foreground_app(&mut self) {
        self.refresh_foreground_if_stale();
        let own_pid = std::process::id();
        let ui_pid = self.ui_child_pid.load(Ordering::Acquire);
        if let Some(app) = self.foreground_app.as_ref() {
            let own_window = is_own_window_pid(app.pid, own_pid, ui_pid);
            if !own_window && !is_shell_process(&app.process_name) {
                let mut inner = self.shared.lock();
                let changed = inner
                    .current_app
                    .as_ref()
                    .map(|a| a.pid != app.pid || a.process_name != app.process_name)
                    .unwrap_or(true);
                if changed {
                    inner.current_app = Some(app.clone());
                }
            }
        }
    }

    /// Poll the OS "reduce motion" preference (cheap SPI query); affects
    /// engine routing even when no UI is open.
    pub(super) fn poll_reduce_motion(&self) {
        // OS reduced-motion may change while running.
        let reduce = platform::is_os_reduce_motion();
        if self.os_reduce.swap(reduce, Ordering::Relaxed) != reduce {
            self.shared.lock().os_reduce_motion = reduce;
            self.shared.wake_ui();
        }
    }
}
