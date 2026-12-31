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

/// Clamp a raw display refresh rate to the pacer's supported range.
pub(super) fn clamp_pacer_refresh(hz: u32) -> u32 {
    hz.clamp(30, 240)
}

/// `(pacer refresh Hz, monitor topology signature)` observed for a display
/// state. Used by the `WM_DISPLAYCHANGE` handler to avoid restarting the pacer
/// when neither the effective refresh rate nor the monitor topology changed
/// (PS-6).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct DisplayRefreshState {
    pub(super) refresh_hz: u32,
    pub(super) topology: u64,
}

fn mix_bytes(hash: &mut u64, bytes: &[u8]) {
    for byte in bytes {
        *hash ^= u64::from(*byte);
        *hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
}

/// Stable, order-independent signature of the monitor topology: per-monitor
/// device name, geometry, refresh rate and primary flag, sorted by tuple. A
/// monitor add/remove, mode/resolution change or per-monitor refresh change
/// yields a different signature; a pure DPI/scale change does not affect the
/// pacer's Hz and is intentionally not part of it.
pub(super) fn display_topology_signature(monitors: &[platform::MonitorInfo]) -> u64 {
    let mut rows: Vec<(&str, i32, i32, i32, i32, u32, bool)> = monitors
        .iter()
        .map(|m| {
            (
                m.device_name.as_str(),
                m.x,
                m.y,
                m.width_px,
                m.height_px,
                m.refresh_hz,
                m.is_primary,
            )
        })
        .collect();
    rows.sort_unstable();
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for (name, x, y, width, height, refresh_hz, primary) in rows {
        mix_bytes(&mut hash, name.as_bytes());
        for value in [x, y, width, height] {
            mix_bytes(&mut hash, &value.to_le_bytes());
        }
        mix_bytes(&mut hash, &refresh_hz.to_le_bytes());
        mix_bytes(&mut hash, &[u8::from(primary)]);
    }
    hash
}

/// Whether a `WM_DISPLAYCHANGE` should restart the pacer (PS-6): only when the
/// pacer is not running, or the refresh rate / monitor topology actually
/// changed versus the last observed display state. `previous == None` (first
/// event, or after another path restarted the pacer) restarts once so the new
/// mode is picked up.
pub(super) fn display_change_needs_pacer_restart(
    previous: Option<&DisplayRefreshState>,
    next: &DisplayRefreshState,
    pacer_running: bool,
) -> bool {
    !pacer_running || previous.is_none_or(|previous| previous != next)
}

/// Snapshot the current effective pacer refresh and monitor topology (call
/// after `invalidate_monitor_cache()` so the cached monitor data is fresh).
pub(super) fn current_display_refresh_state(compositor: bool) -> DisplayRefreshState {
    let raw_hz = if compositor {
        platform::primary_refresh_hz()
    } else {
        platform::cursor_refresh_hz()
    };
    DisplayRefreshState {
        refresh_hz: clamp_pacer_refresh(raw_hz),
        topology: display_topology_signature(&platform::list_monitors()),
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
        let refresh = clamp_pacer_refresh(raw_hz);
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
        // Any pacer (re)start makes a previously recorded display-change state
        // stale: the next WM_DISPLAYCHANGE must re-evaluate instead of trusting
        // an older observation (PS-6). Callers that recorded a state for this
        // restart (the DisplayChanged handler) re-store it after this call.
        self.last_display_change_state = None;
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
