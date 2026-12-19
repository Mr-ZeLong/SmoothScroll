//! Engine worker thread: receives captured wheel decisions and pacing ticks,
//! steps the motion engine and injects output with SendInput. Records stats.

use smoothscroll_core::engine::ScrollEngine;
use smoothscroll_core::routing::{Axis, InputSource, RouteDecision};
use smoothscroll_platform as platform;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::Arc;

use crate::shared::Shared;

#[derive(Clone, Debug)]
pub struct WheelJob {
    pub decision: RouteDecision,
    /// Shared target resolved by the hook. Carries the process name used for
    /// trace lines and stats keys without cloning it into `RouteDecision`.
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

fn axis_idx(axis: Axis) -> usize {
    match axis {
        Axis::Vertical => 0,
        Axis::Horizontal => 1,
    }
}

/// Minimum interval between local-day checks on the engine thread. The pacer
/// ticks at 160–240 Hz; querying `GetLocalTime` and formatting a date string on
/// every tick was pure hot-path overhead. Checking at most once per second
/// keeps the local-midnight stats rollover within ~1 s.
const DAY_CHECK_INTERVAL_MS: f64 = 1000.0;

fn run(
    shared: Arc<Shared>,
    rx: Receiver<EngineMsg>,
    active: Arc<AtomicBool>,
    wake: Option<platform::PacerWake>,
) {
    let mut engine = ScrollEngine::new();
    let mut last_process = [String::new(), String::new()];
    // Canonical stats key for `last_process[idx]`: recomputed only when the
    // routed process changes, so emitted frames skip canonicalisation.
    let mut last_stats_key = [String::new(), String::new()];
    let mut last_step_ms: f64 = 0.0;
    let mut last_day_check_ms: f64 = -1.0;
    let mut running = false;
    let mut notch_frac: f64 = 0.0;
    let mut stats_day = platform::local_date_string();
    let mut out_frames = 0u32;
    let mut out_total = 0i64;
    // Diagnostic tracing is opt-in (`SMOOTHSCROLL_TRACE=1`): the wheel-raw and
    // motion-done lines are high-volume/lifecycle diagnostics that perform
    // synchronous file I/O on this thread, which also emits SendInput. Normal
    // mode therefore does no engine-thread file I/O (not even at burst end).
    let trace = std::env::var("SMOOTHSCROLL_TRACE").is_ok_and(|v| v == "1");

    while let Ok(msg) = rx.recv() {
        match msg {
            EngineMsg::Wheel(job) => {
                let idx = axis_idx(job.decision.axis);
                let process = job.target.process_name.as_str();
                // Only touch the reused process buffer when the routed app
                // actually changes; `clear`+`push_str` keeps its capacity.
                if last_process[idx] != process {
                    last_process[idx].clear();
                    last_process[idx].push_str(process);
                    // Canonical stats key: borrows when the process name is
                    // already canonical lowercase; copy into the reused buffer.
                    let key = smoothscroll_core::settings::canonical_process_key_cow(process);
                    last_stats_key[idx].clear();
                    last_stats_key[idx].push_str(&key);
                }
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
                // Count physical notches for stats (high-res/touchpad deltas
                // are fractional; accumulate).
                let raw = job.raw_delta.unsigned_abs() as f64;
                if raw > 0.0 {
                    notch_frac += raw / 120.0;
                    let whole = notch_frac.floor();
                    if whole >= 1.0 {
                        notch_frac -= whole;
                        shared.record_notch(whole as u64);
                    }
                }
            }
            EngineMsg::Tick(now_ms) => {
                if !running || !active.load(Ordering::Acquire) {
                    continue;
                }
                let dt = (now_ms - last_step_ms).clamp(0.0, 50.0);
                last_step_ms = now_ms;
                // Roll over stats at local midnight (throttled: see
                // `DAY_CHECK_INTERVAL_MS`; the first tick always checks).
                if let Some(today) = day_check(&mut stats_day, &mut last_day_check_ms, now_ms) {
                    shared.ensure_stats_date(&today);
                }
                let outputs = engine.step(dt, now_ms);
                if !outputs.is_empty() {
                    out_frames += 1;
                }
                for out in outputs {
                    out_total += out.delta as i64;
                    if !platform::emit_wheel(out.axis, out.delta) {
                        let _ = shared; // best effort; stats still count intended travel
                    }
                    let idx = axis_idx(out.axis);
                    let velocity = if dt > 0.0 {
                        out.delta.abs() as f64 / dt * 1000.0
                    } else {
                        0.0
                    };
                    shared.record_output_key(&last_stats_key[idx], out.delta, velocity, dt);
                }
                if !engine.has_pending() {
                    running = false;
                    active.store(false, Ordering::Release);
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
    let _ = shared;
}

/// Returns `Some(today)` once per local day change. The wall clock/date is
/// queried at most once per `DAY_CHECK_INTERVAL_MS` (`last_check_ms < 0.0`
/// forces the first tick to check); `last` reuses its buffer on change.
fn day_check(last: &mut String, last_check_ms: &mut f64, now_ms: f64) -> Option<String> {
    if *last_check_ms >= 0.0 && now_ms - *last_check_ms < DAY_CHECK_INTERVAL_MS {
        return None;
    }
    *last_check_ms = now_ms;
    let today = platform::local_date_string();
    if today != *last {
        last.clear();
        last.push_str(&today);
        Some(today)
    } else {
        None
    }
}
