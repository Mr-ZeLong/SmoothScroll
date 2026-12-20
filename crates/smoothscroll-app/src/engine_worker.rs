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
            }
            EngineMsg::Tick(now_ms) => {
                if !running || !active.load(Ordering::Acquire) {
                    continue;
                }
                let dt = (now_ms - last_step_ms).clamp(0.0, 50.0);
                last_step_ms = now_ms;
                let outputs = engine.step(dt, now_ms);
                if !outputs.is_empty() {
                    out_frames += 1;
                }
                for out in outputs {
                    out_total += out.delta as i64;
                    let _ = platform::emit_wheel(out.axis, out.delta);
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
}
