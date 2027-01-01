//! Runtime main loop: tray/hotkey/WakeEvent intake, periodic checks and
//! runtime snapshot publishing.

use super::*;

/// Maximum tray events handled in one main-loop iteration. Any remainder stays
/// in the channel and is drained on the next iteration without blocking (see
/// [`wait_ms_with_tray_backlog`]), so a burst can neither stall one iteration
/// indefinitely nor lose events.
const MAX_TRAY_EVENTS_PER_TICK: usize = 16;

/// Wait hint for the main wake: when a full tray batch was consumed there may
/// be more queued events, so return 0 (poll immediately) instead of blocking on
/// the wake event for up to 300/1000 ms. A batch that was not full leaves the
/// normal deadline-based wait untouched. The next iteration handles the
/// remainder; if nothing remains it falls through to the normal wait.
fn wait_ms_with_tray_backlog(base_wait_ms: u32, tray_batch_full: bool) -> u32 {
    if tray_batch_full {
        0
    } else {
        base_wait_ms
    }
}

impl Runtime {
    pub(super) fn main_loop(&mut self) -> i32 {
        // Seed the current-app snapshot before any UI opens so a tray-panel
        // launch immediately knows what was in the foreground.
        self.poll_foreground();
        let settings = self.shared.settings();
        let should_open = self.args.tray_panel
            || self.args.show_settings
            || (!self.args.minimized
                && (!settings.start_minimized || settings.onboarding_completed_at.is_none()));
        if self.args.tray_panel {
            self.open_tray_panel(None);
        } else if should_open {
            self.show_settings();
        }

        let mut quit = false;
        // `woken` is true when the previous wait was satisfied by the main
        // wake event (tray/hotkey/UI save/reset/quit) rather than a timeout.
        // The first pass is treated as woken so startup file/state checks run
        // immediately. An event wake forces an immediate settings-file mtime
        // check even if the 300 ms gate has not elapsed, so a UI child save is
        // reloaded in milliseconds instead of waiting for the next idle tick.
        let mut woken = true;
        while !quit {
            // Reap the UI child process when its window closes.
            self.poll_ui_child();

            // Fallback quit channel from the UI child (written when the cookie
            // or tray host is unavailable): a one-shot marker file. Checked on
            // every iteration; the UI signals the main wake after writing it.
            let quit_marker = self.paths.config_dir.join("quit-request");
            if quit_marker.is_file() {
                let _ = std::fs::remove_file(&quit_marker);
                self.paths.log("tray quit requested (ui fallback marker)");
                break;
            }

            // --- second-launch request ------------------------------------
            // A second instance writes `second-instance.json` (with its
            // `--tab`/`--tray-panel`/`--topmost`/`--no-auto-close`/`--scroll`
            // flags) and signals the main wake when it can; polling here also
            // covers a missing cookie/tray host and a request written just as
            // the runtime starts. Consuming it opens/forwards the UI.
            self.poll_second_instance_request();

            // --- tray clicks ----------------------------------------------
            // Bounded batch: at most `MAX_TRAY_EVENTS_PER_TICK` events per
            // iteration; a full batch means more may be queued and the wait
            // below becomes non-blocking so the remainder is drained next.
            let tray_events: Vec<TrayEvent> = self
                .tray_rx
                .as_ref()
                .map(|rx| rx.try_iter().take(MAX_TRAY_EVENTS_PER_TICK).collect())
                .unwrap_or_default();
            let tray_batch_full = tray_events.len() >= MAX_TRAY_EVENTS_PER_TICK;
            for event in tray_events {
                // Stop processing further batched events once Quit has been
                // observed: a LeftClick/OpenSettings after Quit must not
                // toggle/open a window for a runtime that is exiting.
                if quit {
                    break;
                }
                match event {
                    TrayEvent::LeftClick => self.toggle_smoothing(),
                    TrayEvent::LeftDoubleClick => self.show_settings(),
                    TrayEvent::RightClick { x, y } => self.open_tray_panel(Some((x, y))),
                    TrayEvent::OpenSettings => self.show_settings(),
                    TrayEvent::Quit => {
                        self.paths.log("tray quit requested");
                        quit = true;
                        break;
                    }
                    TrayEvent::DisplayChanged => {
                        if quit {
                            continue;
                        }
                        // Drop the 3 s monitor cache before comparing/restarting:
                        // without this, `start_pacer`/`cursor_refresh_hz` could
                        // read the pre-change refresh rate and restart at the old
                        // Hz.
                        platform::invalidate_monitor_cache();
                        // Compare the effective refresh rate and monitor
                        // topology with the last display-change observation: a
                        // notification that changed neither (e.g. DPI/work-area
                        // only) must not restart the pacer (PS-6).
                        let compositor = self.pacer_compositor;
                        let next = super::pacer::current_display_refresh_state(compositor);
                        let pacer_running = self.pacer.as_ref().is_some_and(|p| p.is_running());
                        let restart = super::pacer::display_change_needs_pacer_restart(
                            self.last_display_change_state.as_ref(),
                            &next,
                            pacer_running,
                        );
                        self.last_display_check = Instant::now();
                        if restart {
                            self.paths.log(&format!(
                                "display change notification; refreshing pacer (refresh_hz={} topology={:016x})",
                                next.refresh_hz, next.topology
                            ));
                            if self.wheel_tx.is_some() {
                                self.start_pacer(compositor);
                            }
                        } else {
                            self.paths.log(&format!(
                                "display change notification: refresh/topology unchanged (refresh_hz={} topology={:016x}); pacer kept",
                                next.refresh_hz, next.topology
                            ));
                        }
                        // `start_pacer` clears this to invalidate older state;
                        // store the state we just observed/restarted at.
                        self.last_display_change_state = Some(next);
                    }
                    TrayEvent::SessionUnlocked => {
                        if quit {
                            continue;
                        }
                        // The 1 Hz health tick may already have seen a normal
                        // foreground, cleared `session_locked` and refreshed
                        // hook+pacer; the event is then merged into that recent
                        // refresh instead of restarting hook+pacer again (PS-6
                        // dedupe). A lock that was never detected (no recent
                        // refresh) still refreshes here as the recovery signal.
                        let since_last_refresh = self.last_hook_pacer_refresh.elapsed();
                        if super::health::unlock_event_needs_refresh(
                            self.session_locked,
                            since_last_refresh,
                            RESUME_REFRESH_COALESCE,
                        ) {
                            self.session_locked = false;
                            platform::invalidate_monitor_cache();
                            self.refresh_hook_and_pacer("session unlocked (event)");
                        } else {
                            self.paths.log(&format!(
                                "session unlock event coalesced (tick already refreshed {} ms ago)",
                                since_last_refresh.as_millis()
                            ));
                        }
                    }
                    TrayEvent::SystemResume => {
                        if quit {
                            continue;
                        }
                        self.session_locked = false;
                        let since_last_refresh = self.last_hook_pacer_refresh.elapsed();
                        if super::health::resume_refresh_needed(
                            since_last_refresh,
                            RESUME_REFRESH_COALESCE,
                        ) {
                            platform::invalidate_monitor_cache();
                            self.refresh_hook_and_pacer("system resumed");
                        } else {
                            // Coalesce a resume right after an unlock/tick/resume
                            // refresh into that refresh (PS-6): the hook and
                            // pacer were refreshed <RESUME_REFRESH_COALESCE ago.
                            self.paths.log(&format!(
                                "system resume refresh coalesced (last hook/pacer refresh {} ms ago)",
                                since_last_refresh.as_millis()
                            ));
                        }
                    }
                    TrayEvent::TrayLost => {
                        if quit {
                            continue;
                        }
                        // The tray host lost its icon (TaskbarCreated re-add
                        // failed) or its message loop died. Stop/join it (the
                        // wait is bounded) and install a fresh host; if the
                        // respawn fails the normal 5 s retry below takes over.
                        self.paths
                            .log("tray host lost its icon or exited; restarting tray host");
                        if let Some(tray) = self.tray.take() {
                            tray.stop();
                        }
                        self.tray_rx = None;
                        self.tray_last_retry = Instant::now();
                        if self.try_spawn_tray() {
                            self.paths.log("tray icon installed (restarted)");
                            self.update_tray_tooltip();
                        }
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

            // --- hook health / session lock / display refresh --------------
            if self.last_health_check.elapsed() >= HOOK_HEALTH_INTERVAL {
                self.last_health_check = Instant::now();
                self.check_hook_and_session_health();
            }
            if self.last_display_check.elapsed() >= DISPLAY_REFRESH_INTERVAL {
                self.last_display_check = Instant::now();
                self.check_display_refresh();
            }
            // Tray install failed at startup (taskbar not ready at logon,
            // Explorer restart): retry with a cooldown so the runtime cannot
            // stay invisible/unreachable for the rest of the session.
            if self.tray.is_none() && self.tray_last_retry.elapsed() >= TRAY_RETRY_INTERVAL {
                self.tray_last_retry = Instant::now();
                if self.try_spawn_tray() {
                    self.paths.log("tray icon installed (retry)");
                    self.update_tray_tooltip();
                }
            }

            // --- foreground/monitor polling --------------------------------
            // A live UI child needs the current-app/monitor snapshot at the
            // UI wake cadence (300 ms); tray-only only needs the OS
            // reduce-motion preference, polled at the 1 s idle cadence.
            if self.last_foreground_poll.elapsed() >= self.foreground_poll_interval() {
                self.last_foreground_poll = Instant::now();
                // Reduced-motion can change while tray-only and affects the
                // engine's routing, so it is polled continuously; resolving the
                // foreground app + monitor (HWND -> PID -> exe/title/monitor)
                // is only needed while a UI child is alive (and when opening
                // one, see `open_ui`).
                self.poll_reduce_motion();
                if self.ui_child.is_some() {
                    self.poll_foreground_app();
                }
            }

            // --- pick up settings written by the UI child -------------------
            // A `woken` event (UI save / quit / tray or hotkey signal) forces
            // an immediate mtime check; the 300 ms gate
            // stays as the fallback when the event is unavailable. Tray-only
            // idle wakes at most every 1 s, so an external settings edit
            // converges within ~1 s there.
            if woken || self.last_file_poll.elapsed() >= FILE_POLL_INTERVAL_UI {
                self.last_file_poll = Instant::now();
                self.poll_settings_reload();
            }

            // --- publish runtime state for the UI child --------------------
            if self.last_runtime_write.elapsed() >= RUNTIME_SNAPSHOT_INTERVAL {
                self.last_runtime_write = Instant::now();
                if self.ui_child.is_some() {
                    self.write_runtime_snapshot();
                }
            }

            // --- retry a failed runtime toggle save with backoff ------------
            // `dirty_since` is the next allowed retry time after a failure.
            if self.dirty && self.dirty_since.is_none_or(|t| Instant::now() >= t) {
                self.retry_pending_toggle();
            }

            // Block on the named main wake event until the next due deadline:
            // at most 300 ms with a live UI child (file poll / snapshot / child
            // reap fallback), at most 1000 ms tray-only, or sooner when a
            // dirty retry or health/display deadline is due. Tray and
            // hotkey threads and the UI child signal the event after queueing
            // their payload, so those wake the loop immediately; the timeout
            // is only the fallback when no event arrives.
            let base_wait_ms = self.next_loop_wait_ms(Instant::now());
            let wait_ms = wait_ms_with_tray_backlog(base_wait_ms, tray_batch_full);
            woken = self.wait_for_next_loop_tick(wait_ms);
        }
        self.cleanup();
        0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[allow(
        clippy::assertions_on_constants,
        reason = "asserts the compile-time tray batch cap tuning constant stays bounded"
    )]
    fn tray_batch_cap_is_bounded_and_nonzero() {
        assert!(MAX_TRAY_EVENTS_PER_TICK >= 1);
        assert!(
            MAX_TRAY_EVENTS_PER_TICK <= 64,
            "per-iteration tray batch cap must stay small; got {MAX_TRAY_EVENTS_PER_TICK}"
        );
    }

    #[test]
    fn full_tray_batch_makes_the_next_wait_non_blocking() {
        // Normal state: wait follows the deadline computation (1..=1000 ms).
        assert_eq!(wait_ms_with_tray_backlog(300, false), 300);
        assert_eq!(wait_ms_with_tray_backlog(1000, false), 1000);
        assert_eq!(wait_ms_with_tray_backlog(1, false), 1);
        // A full batch (possibly more queued): do not block; poll immediately
        // so the remaining events are drained on the next iteration.
        assert_eq!(wait_ms_with_tray_backlog(300, true), 0);
        assert_eq!(wait_ms_with_tray_backlog(1000, true), 0);
    }
}
