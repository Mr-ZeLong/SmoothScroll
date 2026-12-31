//! Pacer lifecycle: timer/compositor pacing startup, refresh rate and label.

use smoothscroll_platform::PacerMode;

use super::*;

/// Human-readable pacer status label including the **actual** pacing state
/// and the active refresh rate.
///
/// * `requested_compositor`: the configured pacing mode (`settings.compositor_pacing`).
/// * `actual_compositor`: `Pacer::is_compositor_active()` — false while a
///   requested compositor pacer is in its high-resolution-timer fallback (e.g.
///   RDP/VM/DWM failure).
/// * `running`: `Pacer::is_running()` — false when the pacer thread could not
///   be started or is gone.
///
/// The label never claims "Compositor / VSync" when the pacer is actually
/// pacing from the timer.
pub(super) fn pacer_label(
    requested_compositor: bool,
    actual_compositor: bool,
    running: bool,
    hz: u32,
) -> String {
    if !running {
        return format!("Pacer unavailable · {hz} Hz");
    }
    if actual_compositor {
        format!("Compositor / VSync · {hz} Hz")
    } else if requested_compositor {
        format!("Timer fallback · {hz} Hz (compositor unavailable)")
    } else {
        format!("High-resolution timer · {hz} Hz")
    }
}

impl Runtime {
    pub(super) fn start_pacer(&mut self, compositor: bool) {
        if let Some(old) = self.pacer.take() {
            old.stop();
        }
        let mode = if compositor {
            PacerMode::Compositor
        } else {
            PacerMode::Timer
        };
        // Timer pacing follows the monitor under the cursor; compositor mode is
        // driven by DwmFlush, with the primary refresh used for fallback/label.
        let raw_hz = if compositor {
            platform::primary_refresh_hz()
        } else {
            platform::cursor_refresh_hz()
        };
        let refresh = raw_hz.clamp(30, 240);
        let active = self.active.clone();
        let wake = self.wake.clone();
        // Nothing to drive without an engine channel bound.
        if !self.tick_sink.is_bound() {
            return;
        }
        // The pacer holds the shared tick sink, not a fixed sender, so an
        // engine-worker restart can rebind ticks to the new channel without
        // restarting the pacer (audit P1-1).
        let tick_sink = self.tick_sink.clone();
        self.paths.log(&format!(
            "pacer start: mode={} refresh_hz={} source={}",
            if compositor { "compositor" } else { "timer" },
            refresh,
            if compositor { "primary" } else { "cursor" }
        ));
        let pacer = platform::spawn_pacer(mode, refresh, Some(active.clone()), wake, move || {
            if active.load(Ordering::Relaxed) {
                let now = platform::monotonic_ms() as f64;
                let _ = tick_sink.send_tick(now);
            }
        });
        let running = pacer.is_running();
        let actual_compositor = pacer.is_compositor_active();
        if !running {
            self.paths.log(
                "pacer failed to start; smooth motion will not advance (retrying on health ticks)",
            );
        } else if compositor && !actual_compositor {
            self.paths.log(&format!(
                "pacer started in timer fallback (requested compositor/VSync; refresh_hz={refresh})"
            ));
        }
        self.pacer = Some(pacer);
        self.pacer_compositor = compositor;
        self.pacer_refresh_hz = refresh;
        self.pacer_last_retry = Instant::now();
        self.publish_pacer_status(running, actual_compositor);
    }

    /// Publish the pacer's actual state (running + compositor active vs timer
    /// fallback) to the shared runtime status (`ui-runtime.json`), instead of
    /// echoing only the configured mode.
    pub(super) fn publish_pacer_status(&mut self, running: bool, actual_compositor: bool) {
        let label = pacer_label(
            self.pacer_compositor,
            actual_compositor,
            running,
            self.pacer_refresh_hz,
        );
        self.shared.set_runtime(|r| {
            r.compositor_active = actual_compositor;
            r.pacer_label = label;
        });
    }
}
