//! Event-driven main-loop wake: pure timeout computation (`next_loop_wait_ms`),
//! the named-event wait and the runtime -> UI-child wake signal.

use super::*;

/// Open a named wake event, logging the degraded paths once at call time
/// (callers invoke this during startup): a hostile pre-created named object is
/// replaced by a private in-process fallback, and creation failure means the
/// caller must rely on its polling fallback. Returns `None` only when no event
/// was created at all.
pub(super) fn open_wake_or_log(
    name: &str,
    paths: &AppPaths,
    what: &str,
    fallback: &str,
) -> Option<platform::WakeEvent> {
    match platform::open_wake(name) {
        platform::WakeOpen::Shared(event) => Some(event),
        platform::WakeOpen::PrivateFallback(event) => {
            paths.log(&format!(
                "{what} wake event private fallback ({fallback}; cross-process wake unavailable)"
            ));
            Some(event)
        }
        platform::WakeOpen::Unavailable => {
            paths.log(&format!(
                "{what} wake event unavailable (fallback: {fallback})"
            ));
            None
        }
    }
}

/// Deadline inputs for [`next_loop_wait_ms`].
#[derive(Clone, Copy, Debug)]
pub(super) struct LoopWaitInputs {
    pub(super) now: Instant,
    /// A live UI child: wait is capped at [`UI_LOOP_MAX_WAIT_MS`] so the
    /// 300 ms file fallback / snapshot / child reaping stay responsive.
    pub(super) ui_child: bool,
    /// Next due time of the 1 s hook-health check.
    pub(super) health_due: Instant,
    /// Next due time of the 2 s display-refresh poll.
    pub(super) display_due: Instant,
    /// Next due time of the foreground / reduce-motion poll.
    pub(super) foreground_due: Instant,
    /// Next due time of the runtime file fallback poll (300 ms); only drives
    /// the wait while a UI child is alive (tray-only the 1 s idle wait is the
    /// fallback for external settings edits).
    pub(super) file_due: Instant,
    /// Next due time of the runtime snapshot publish (300 ms); only drives
    /// the wait while a UI child is alive.
    pub(super) ui_due: Instant,
    /// Deadline of a failed-toggle retry (`None` when clean).
    pub(super) retry_due: Option<Instant>,
}

/// Pure timeout computation for the runtime main loop: how long to block on
/// the named main wake event, in milliseconds.
///
/// * Tray-only: `min(1000, next due check)` — idle max 1000 ms; a pending
///   dirty-toggle retry due sooner (e.g. the 500 ms first backoff) shortens
///   the wait to that exact deadline.
/// * UI child alive: capped at 300 ms (file poll / snapshot / child reaping),
///   with the same deadline checks (foreground poll every 300 ms).
/// * A deadline already due yields 1 ms (never 0: the caller re-runs the due
///   checks first, so an overdue deadline cannot busy-spin at 0 ms).
/// * Always clamped to `1..=1000` ms; the 1000 ms cap is also the tray-only
///   idle ceiling when no check is due sooner.
pub(super) fn next_loop_wait_ms(input: &LoopWaitInputs) -> u32 {
    let mut wait = if input.ui_child {
        UI_LOOP_MAX_WAIT_MS
    } else {
        IDLE_LOOP_MAX_WAIT_MS
    };
    let mut consider = |due: Instant| {
        let remaining = due.saturating_duration_since(input.now);
        // Round sub-millisecond remainders up so a deadline 0.4 ms away waits
        // 1 ms instead of waking immediately and re-checking; overdue -> 0.
        let ms_u = remaining.as_millis().saturating_add(u128::from(
            !remaining.subsec_nanos().is_multiple_of(1_000_000),
        ));
        let ms = ms_u.min(u32::MAX as u128) as u32;
        wait = wait.min(ms);
    };
    consider(input.health_due);
    consider(input.display_due);
    consider(input.foreground_due);
    if input.ui_child {
        consider(input.file_due);
        consider(input.ui_due);
    }
    if let Some(retry) = input.retry_due {
        consider(retry);
    }
    wait.clamp(MIN_LOOP_WAIT_MS, MAX_LOOP_WAIT_MS)
}

impl Runtime {
    /// Deadline inputs for the next main-loop wait.
    pub(super) fn next_loop_wait_ms(&self, now: Instant) -> u32 {
        next_loop_wait_ms(&LoopWaitInputs {
            now,
            ui_child: self.ui_child.is_some(),
            health_due: self.last_health_check + HOOK_HEALTH_INTERVAL,
            display_due: self.last_display_check + DISPLAY_REFRESH_INTERVAL,
            foreground_due: self.last_foreground_poll + self.foreground_poll_interval(),
            file_due: self.last_file_poll + FILE_POLL_INTERVAL_UI,
            ui_due: self.last_runtime_write + RUNTIME_SNAPSHOT_INTERVAL,
            retry_due: if self.dirty { self.dirty_since } else { None },
        })
    }

    /// Block until the named main wake event is signaled or `timeout_ms`
    /// elapses. Returns true when woken by an event (false on timeout, or
    /// when the event is unavailable and the loop falls back to sleeping).
    pub(super) fn wait_for_next_loop_tick(&self, timeout_ms: u32) -> bool {
        match &self.main_wake {
            Some(wake) => wake.wait(timeout_ms),
            None => {
                std::thread::sleep(Duration::from_millis(timeout_ms as u64));
                false
            }
        }
    }

    /// Signal the live UI child's named wake event, if present (best effort;
    /// the child's 1 s idle file poll remains the fallback).
    pub(super) fn signal_ui_wake(&self) {
        if let Some(wake) = &self.ui_wake {
            wake.signal();
        }
    }
}
