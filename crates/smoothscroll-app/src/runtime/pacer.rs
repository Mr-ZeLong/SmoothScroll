//! Pacer lifecycle: timer/compositor pacing startup, refresh rate and label.

use smoothscroll_platform::PacerMode;

use super::*;

/// Human-readable pacer status label including the active refresh rate.
pub(super) fn pacer_label(compositor: bool, hz: u32) -> String {
    if compositor {
        format!("Compositor / VSync · {hz} Hz")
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
        let wheel_tx = match self.wheel_tx.clone() {
            Some(tx) => tx,
            None => return,
        };
        self.paths.log(&format!(
            "pacer start: mode={} refresh_hz={} source={}",
            if compositor { "compositor" } else { "timer" },
            refresh,
            if compositor { "primary" } else { "cursor" }
        ));
        let pacer = platform::spawn_pacer(mode, refresh, Some(active.clone()), wake, move || {
            if active.load(Ordering::Relaxed) {
                let now = platform::monotonic_ms() as f64;
                let _ = wheel_tx.send(EngineMsg::Tick(now));
            }
        });
        if !pacer.is_running() {
            self.paths
                .log("pacer failed to start; smooth motion will not advance");
        }
        self.pacer = Some(pacer);
        self.pacer_compositor = compositor;
        self.pacer_refresh_hz = refresh;
        self.shared.set_runtime(|r| {
            r.compositor_active = compositor;
            r.pacer_label = pacer_label(compositor, refresh);
        });
    }
}
