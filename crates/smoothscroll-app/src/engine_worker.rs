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

fn run(
    shared: Arc<Shared>,
    rx: Receiver<EngineMsg>,
    active: Arc<AtomicBool>,
    wake: Option<platform::PacerWake>,
) {
    let mut engine = ScrollEngine::new();
    let mut last_process = [String::new(), String::new()];
    let mut last_step_ms: f64 = 0.0;
    let mut running = false;
    let mut notch_frac: f64 = 0.0;
    let mut stats_day = platform::local_date_string();
    let mut out_frames = 0u32;
    let mut out_total = 0i64;
    // Per-wheel tracing is opt-in (`SMOOTHSCROLL_TRACE=1`): it is high-volume
    // (one line per wheel event) and does synchronous file I/O on this thread,
    // which also emits SendInput. Lifecycle errors and `motion done` stay on.
    let trace_wheel = std::env::var("SMOOTHSCROLL_TRACE").is_ok_and(|v| v == "1");

    while let Ok(msg) = rx.recv() {
        match msg {
            EngineMsg::Wheel(job) => {
                let idx = axis_idx(job.decision.axis);
                last_process[idx] = job.decision.process_name.clone();
                engine.on_wheel(
                    job.decision.axis,
                    job.decision.delta,
                    job.at_ms,
                    &job.decision.effective,
                    &job.decision.flags,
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
                if trace_wheel {
                    shared.log(&format!(
                        "wheel raw={} axis={:?} source={:?} capture={} pass={:?} target={} at={:.1} step={} q={} mode={:?} instant={}",
                        job.raw_delta,
                        job.decision.axis,
                        job.source,
                        job.decision.capture,
                        job.decision.pass,
                        job.decision.process_name,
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
                // Roll over stats at local midnight.
                if let Some(today) = day_check(&mut stats_day) {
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
                    let process = last_process[idx].as_str();
                    let velocity = if dt > 0.0 {
                        out.delta.abs() as f64 / dt * 1000.0
                    } else {
                        0.0
                    };
                    shared.record_output(process, out.delta, velocity, dt);
                }
                if !engine.has_pending() {
                    running = false;
                    active.store(false, Ordering::Release);
                    if out_frames > 0 {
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

/// Returns `Some(today)` once per local day change (throttled cheaply by
/// checking the date string only when the wall clock second changes).
fn day_check(last: &mut String) -> Option<String> {
    let today = platform::local_date_string();
    if &today != last {
        *last = today.clone();
        Some(today)
    } else {
        None
    }
}
