//! Engine worker thread: receives captured wheel decisions and pacing ticks,
//! steps the motion engine and injects output with SendInput.

use smoothscroll_core::engine::ScrollEngine;
use smoothscroll_core::routing::{InputSource, RouteDecision};
use smoothscroll_platform as platform;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::Arc;

use crate::shared::Shared;

#[derive(Clone, Debug)]
pub struct WheelJob {
    pub decision: RouteDecision,
    /// Shared target resolved by the hook. Carries the process name used for
    /// trace lines without cloning it into `RouteDecision`.
    pub target: Arc<platform::AppTarget>,
    pub at_ms: f64,
    pub raw_delta: i32,
    pub source: InputSource,
}

pub enum EngineMsg {
    Wheel(WheelJob),
    Tick(f64),
    Stop,
}

pub fn spawn_engine_worker(
    shared: Arc<Shared>,
    rx: Receiver<EngineMsg>,
    active: Arc<AtomicBool>,
    wake: Option<platform::PacerWake>,
) -> std::thread::JoinHandle<()> {
    std::thread::Builder::new()
        .name("smoothscroll-engine".to_owned())
        .spawn(move || run(shared, rx, active, wake))
        .expect("failed to spawn engine worker")
}

fn run(
    shared: Arc<Shared>,
    rx: Receiver<EngineMsg>,
    active: Arc<AtomicBool>,
    wake: Option<platform::PacerWake>,
) {
    let mut engine = ScrollEngine::new();
    let mut last_step_ms: f64 = 0.0;
    let mut running = false;
    // Clear-inertia-on-modifier-press state: only the false→true edge clears,
    // so a modifier held while the wheel arrives (e.g. Alt precision) does not
    // cancel the motion; seeded from the physical state at each motion start.
    let mut prev_modifier_down: Option<bool> = None;
    let mut clear_on_press = false;
    let mut out_frames = 0u32;
    let mut out_total = 0i64;
    // Diagnostic tracing is opt-in (`SMOOTHSCROLL_TRACE=1`): the wheel-raw and
    // motion-done lines are high-volume/lifecycle diagnostics that perform
    // synchronous file I/O on this thread, which also emits SendInput. Normal
    // mode therefore does no engine-thread file I/O (not even at burst end).
    let trace = std::env::var("SMOOTHSCROLL_TRACE").is_ok_and(|v| v == "1");
    // SendInput failure telemetry: count every failed emit and log the first
    // failure immediately, then rate-limit reports to one per
    // `SEND_FAILURE_LOG_INTERVAL_MS` with the accumulated count (a persistent
    // failure at 240 Hz must not flood the log).
    let mut send_failures: u64 = 0;
    let mut unreported_send_failures: u64 = 0;
    let mut last_send_failure_log_ms: Option<u64> = None;

    while let Ok(msg) = rx.recv() {
        match msg {
            EngineMsg::Wheel(job) => {
                engine.on_wheel(
                    job.decision.axis,
                    job.decision.delta,
                    job.at_ms,
                    &job.decision.effective,
                    job.decision.source,
                );
                if !running {
                    last_step_ms = job.at_ms;
                    running = true;
                    prev_modifier_down = Some(any_modifier_down());
                    clear_on_press = shared
                        .settings()
                        .modifier_passthrough
                        .clear_inertia_on_press;
                }
                active.store(true, Ordering::Release);
                // Wake the idle pacer after publishing `active`; the auto-reset
                // event is remembered if the pacer is between checks.
                if let Some(wake) = &wake {
                    wake.signal();
                }
                // Trace only after publishing `active` + waking the pacer so a
                // slow log write can never delay the first paced frame.
                if trace {
                    shared.log(&format!(
                        "wheel raw={} axis={:?} source={:?} capture={} pass={:?} target={} at={:.1} step={} q={} mode={:?} instant={}",
                        job.raw_delta,
                        job.decision.axis,
                        job.source,
                        job.decision.capture,
                        job.decision.pass,
                        job.target.process_name,
                        job.at_ms,
                        job.decision.effective.step_size_px,
                        job.decision.effective.quantum,
                        job.decision.effective.motion_mode,
                        job.decision.effective.instant,
                    ));
                }
            }
            EngineMsg::Tick(now_ms) => {
                if !running || !active.load(Ordering::Acquire) {
                    continue;
                }
                if let Some(prev) = prev_modifier_down {
                    let now_down = any_modifier_down();
                    if modifier_press_clears_inertia(clear_on_press, prev, now_down) {
                        engine.reset();
                        running = false;
                        active.store(false, Ordering::Release);
                        prev_modifier_down = None;
                        out_frames = 0;
                        out_total = 0;
                        if trace {
                            shared
                                .log(&format!("inertia cleared on modifier press at={now_ms:.1}"));
                        }
                        continue;
                    }
                    prev_modifier_down = Some(now_down);
                }
                let dt = (now_ms - last_step_ms).clamp(0.0, 50.0);
                last_step_ms = now_ms;
                let outputs = engine.step(dt, now_ms);
                if !outputs.is_empty() {
                    out_frames += 1;
                }
                for out in outputs {
                    out_total += out.delta as i64;
                    if !platform::emit_wheel(out.axis, out.delta) {
                        send_failures = send_failures.saturating_add(1);
                        unreported_send_failures = unreported_send_failures.saturating_add(1);
                        let now_ms = platform::monotonic_ms();
                        if should_report_send_failures(
                            last_send_failure_log_ms,
                            now_ms,
                            unreported_send_failures,
                        ) {
                            last_send_failure_log_ms = Some(now_ms);
                            shared.log(&format!(
                                "engine: SendInput wheel emit failed (total={send_failures}, {unreported_send_failures} since last report; smoothed output dropped)"
                            ));
                            unreported_send_failures = 0;
                        }
                    }
                }
                if !engine.has_pending() {
                    running = false;
                    active.store(false, Ordering::Release);
                    prev_modifier_down = None;
                    if trace && out_frames > 0 {
                        shared.log(&format!(
                            "motion done total={} frames={} last_tick={:.1}",
                            out_total, out_frames, now_ms
                        ));
                    }
                    out_frames = 0;
                    out_total = 0;
                }
            }
            EngineMsg::Stop => break,
        }
    }
}

/// Minimum interval between SendInput-failure log reports: the first failure
/// is reported immediately, later ones at most once per interval, always with
/// the accumulated count since the previous report.
const SEND_FAILURE_LOG_INTERVAL_MS: u64 = 5_000;

fn should_report_send_failures(last_report_ms: Option<u64>, now_ms: u64, unreported: u64) -> bool {
    unreported > 0
        && last_report_ms
            .is_none_or(|last| now_ms.saturating_sub(last) >= SEND_FAILURE_LOG_INTERVAL_MS)
}

/// True when any physical modifier (Ctrl/Alt/Shift/Win) is currently down.
fn any_modifier_down() -> bool {
    let (ctrl, alt, shift, win) = platform::current_modifier_state();
    ctrl || alt || shift || win
}

/// True only on a false→true modifier transition while the setting is
/// enabled: pressing a modifier during inertia clears it, while a modifier
/// already held when the wheel arrived keeps the normal precision/passthrough
/// behaviour for that scroll.
pub(crate) fn modifier_press_clears_inertia(
    enabled: bool,
    prev_modifier_down: bool,
    now_modifier_down: bool,
) -> bool {
    enabled && !prev_modifier_down && now_modifier_down
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn send_failure_reports_are_rate_limited_but_first_is_immediate() {
        assert!(!should_report_send_failures(None, 100, 0));
        assert!(should_report_send_failures(None, 100, 1));
        assert!(!should_report_send_failures(
            Some(100),
            100 + SEND_FAILURE_LOG_INTERVAL_MS - 1,
            5
        ));
        assert!(should_report_send_failures(
            Some(100),
            100 + SEND_FAILURE_LOG_INTERVAL_MS,
            5
        ));
        // Monotonic clock regression must neither panic nor report early.
        assert!(!should_report_send_failures(Some(100), 50, 3));
    }

    #[test]
    fn inertia_clears_only_on_modifier_press_edge_when_enabled() {
        // Pressing a modifier while inertia runs clears it.
        assert!(modifier_press_clears_inertia(true, false, true));
        // Held modifiers at motion start (e.g. Alt precision) do not cancel.
        assert!(!modifier_press_clears_inertia(true, true, true));
        // Releasing does nothing; neither does a disabled setting.
        assert!(!modifier_press_clears_inertia(true, true, false));
        assert!(!modifier_press_clears_inertia(false, false, true));
        assert!(!modifier_press_clears_inertia(false, true, true));
    }
}
