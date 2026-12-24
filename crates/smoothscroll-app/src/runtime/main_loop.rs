//! Runtime main loop: tray/hotkey/WakeEvent intake, periodic checks and
//! runtime snapshot publishing.

use super::*;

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
                    TrayEvent::DisplayChanged => {
                        self.paths
                            .log("display change notification; refreshing pacer");
                        if self.wheel_tx.is_some() {
                            let compositor = self.pacer_compositor;
                            self.start_pacer(compositor);
                        }
                    }
                    TrayEvent::SessionUnlocked => {
                        self.session_locked = false;
                        self.refresh_hook_and_pacer("session unlocked (event)");
                    }
                    TrayEvent::SystemResume => {
                        self.session_locked = false;
                        self.refresh_hook_and_pacer("system resumed");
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
            let wait_ms = self.next_loop_wait_ms(Instant::now());
            woken = self.wait_for_next_loop_tick(wait_ms);
        }
        self.cleanup();
        0
    }
}
