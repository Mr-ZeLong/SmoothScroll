//! Engine worker thread: receives captured wheel decisions and pacing ticks,
//! steps the motion engine and injects output with SendInput.

use smoothscroll_core::engine::{EngineOutput, ScrollEngine};
use smoothscroll_core::routing::{InputSource, RouteDecision};
use smoothscroll_core::settings::QuickScrollModifier;
use smoothscroll_platform as platform;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex};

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
    /// Cursor screen position at the wheel event (used by the shell UIA path).
    pub x: i32,
    pub y: i32,
}

#[derive(Debug)]
pub enum EngineMsg {
    Wheel(WheelJob),
    Tick(f64),
    Stop,
}

/// Shared, rebindable handle to the engine worker's channel used for pacing
/// ticks.
///
/// The pacer owns a clone of this sink instead of a fixed `Sender<EngineMsg>`.
/// When the engine worker is restarted on a fresh channel
/// (`check_engine_thread_health`), the runtime rebinds the sink so the pacer
/// immediately sends its ticks to the new worker. Previously the pacer kept a
/// clone of the old sender, whose receiver had died with the old worker: after
/// a restart every tick was dropped, the engine never advanced, `active` stayed
/// true forever, and the idle gate never closed (permanent smooth-scrolling
/// loss + continuous `DwmFlush`/timer wakeups; audit P1-1).
#[derive(Clone, Default)]
pub struct EngineTickSink {
    inner: Arc<Mutex<Option<Sender<EngineMsg>>>>,
}

impl EngineTickSink {
    /// Sink bound to `sender` (used by tests and from [`bind_engine_channel`]).
    #[cfg(test)]
    pub fn new(sender: Sender<EngineMsg>) -> Self {
        Self {
            inner: Arc::new(Mutex::new(Some(sender))),
        }
    }

    /// Point ticks at a new engine channel, dropping the previous sender.
    pub fn rebind(&self, sender: Sender<EngineMsg>) {
        *self.inner.lock().unwrap_or_else(|p| p.into_inner()) = Some(sender);
    }

    /// Stop delivering ticks (runtime shutdown / channel torn down).
    pub fn clear(&self) {
        *self.inner.lock().unwrap_or_else(|p| p.into_inner()) = None;
    }

    /// True while a sender is bound (the engine channel exists).
    pub fn is_bound(&self) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_some()
    }

    /// Send one pacing tick to the currently bound engine worker. Returns
    /// `false` when unbound or when the bound receiver is already gone.
    pub fn send_tick(&self, now_ms: f64) -> bool {
        let guard = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        guard
            .as_ref()
            .is_some_and(|tx| tx.send(EngineMsg::Tick(now_ms)).is_ok())
    }
}

/// Install a fresh engine channel on both the hook-facing sender slot and the
/// pacer's tick sink. Shared by initial startup and engine-worker restart so
/// the two bindings can never diverge (the P1-1 regression).
pub fn bind_engine_channel(
    wheel_tx: &mut Option<Sender<EngineMsg>>,
    tick_sink: &EngineTickSink,
    sender: Sender<EngineMsg>,
) {
    *wheel_tx = Some(sender.clone());
    tick_sink.rebind(sender);
}

pub fn spawn_engine_worker(
    shared: Arc<Shared>,
    rx: Receiver<EngineMsg>,
    active: Arc<AtomicBool>,
    wake: Option<platform::PacerWake>,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    // Fallible on purpose (audit R-5): the health tick restarts a dead worker,
    // and a thread-spawn failure there must be logged and retried on the next
    // tick instead of panicking the runtime main loop.
    std::thread::Builder::new()
        .name("smoothscroll-engine".to_owned())
        .spawn(move || run(shared, rx, active, wake))
}

/// Clears the shared `active` flag on every worker exit path, including a
/// panic unwind or an early channel disconnect. Without it a dead worker left
/// `active=true`, keeping the pacer's idle gate open (continuous DwmFlush /
/// timer wakeups) until the health tick noticed the finished thread.
struct ActiveGuard(Arc<AtomicBool>);

impl Drop for ActiveGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

fn run(
    shared: Arc<Shared>,
    rx: Receiver<EngineMsg>,
    active: Arc<AtomicBool>,
    wake: Option<platform::PacerWake>,
) {
    let _active_guard = ActiveGuard(active.clone());
    let mut engine = ScrollEngine::new();
    let mut last_step_ms: f64 = 0.0;
    // Timestamp of the most recent `Wheel` message: the live post-input tail
    // guard is measured from here (audit P2-6).
    let mut last_wheel_ms: f64 = 0.0;
    let mut running = false;
    // Clear-inertia-on-modifier-press state: only the false→true edge clears,
    // so a modifier held while the wheel arrives (e.g. Alt precision) does not
    // cancel the motion; seeded from the physical state at each motion start.
    let mut prev_modifier_down: Option<bool> = None;
    let mut clear_on_press = false;
    // Neutralized-modifier mask for the active quick-scroll job (0 = normal
    // emit). Computed once per `EngineMsg::Wheel` so paced output frames do not
    // re-read settings; cleared when the motion ends.
    let mut quick_mask: u32 = 0;
    let mut out_frames = 0u32;
    let mut out_total = 0i64;
    // Reused output buffer: `step_into` clears and refills it, so steady-state
    // motion does no per-frame `Vec` allocation (audit F6).
    let mut outputs: Vec<EngineOutput> = Vec::with_capacity(2);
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
    let mut last_tail_guard_log_ms: Option<u64> = None;
    // Shell (Explorer) UIA scroll session: created/used on this thread only.
    let mut shell_scroll = platform::ShellScroll::new();

    while let Ok(msg) = rx.recv() {
        match msg {
            EngineMsg::Wheel(job) => {
                last_wheel_ms = job.at_ms;
                shell_scroll.begin_job(
                    platform::is_shell_scroll_process(&job.target.process_name)
                        && !job.decision.flags.zoom,
                    job.target.hwnd,
                    job.x,
                    job.y,
                );
                engine.on_wheel(
                    job.decision.axis,
                    job.decision.delta,
                    job.at_ms,
                    &job.decision.effective,
                    job.decision.source,
                );
                // Compute the quick-scroll neutralization mask once per Wheel
                // job from the current setting; normal/zoom decisions keep
                // emitting with the plain `emit_wheel` path.
                let job_settings = shared.settings();
                quick_mask = if job.decision.flags.quick_scroll {
                    quick_scroll_neutralize_mask(job_settings.quick_scroll_modifier)
                } else {
                    0
                };
                if !running {
                    last_step_ms = job.at_ms;
                    running = true;
                    prev_modifier_down = Some(any_modifier_down());
                    clear_on_press = job_settings.modifier_passthrough.clear_inertia_on_press;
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
                // Live product guard (audit P2-6): never let a pending motion
                // tail (e.g. a long whole-notch ring drain) keep running for
                // tens of seconds after the last wheel input. If motion is
                // still pending MAX_LIVE_MOTION_TAIL_MS after the last Wheel
                // timestamp, drop the tail: reset the engine and clear
                // running/active so the pacer's idle gate closes. The library/
                // oracle engine keeps its full tail semantics unchanged.
                if engine.has_pending() && live_motion_tail_expired(now_ms, last_wheel_ms) {
                    let tail_ms = now_ms - last_wheel_ms;
                    engine.reset();
                    running = false;
                    active.store(false, Ordering::Release);
                    prev_modifier_down = None;
                    quick_mask = 0;
                    out_frames = 0;
                    out_total = 0;
                    let log_now = platform::monotonic_ms();
                    if should_report_tail_guard(last_tail_guard_log_ms, log_now) {
                        last_tail_guard_log_ms = Some(log_now);
                        shared.log(&format!(
                            "engine: live motion tail dropped after {tail_ms:.0} ms without wheel input (pending cleared; library tail semantics unchanged)"
                        ));
                    }
                    continue;
                }
                if let Some(prev) = prev_modifier_down {
                    let now_down = any_modifier_down();
                    if modifier_press_clears_inertia(clear_on_press, prev, now_down) {
                        engine.reset();
                        running = false;
                        active.store(false, Ordering::Release);
                        prev_modifier_down = None;
                        quick_mask = 0;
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
                engine.step_into(dt, now_ms, &mut outputs);
                if !outputs.is_empty() {
                    out_frames += 1;
                }
                for out in &outputs {
                    out_total += out.delta as i64;
                    let emitted = if shell_scroll.apply(out.axis, out.delta) {
                        true
                    } else if quick_mask != 0 {
                        platform::emit_wheel_neutralized(out.axis, out.delta, quick_mask)
                    } else {
                        platform::emit_wheel(out.axis, out.delta)
                    };
                    if !emitted {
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
                    quick_mask = 0;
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

/// Product decision for the live runtime (audit P2-6): the longest post-input
/// tail a pending motion may keep running after the last `Wheel` timestamp.
/// The library/oracle engine itself keeps its full (possibly tens of seconds)
/// ring-drain semantics; only the resident runtime drops the tail at this cap.
pub const MAX_LIVE_MOTION_TAIL_MS: u64 = 5_000;

/// Minimum interval between live-tail-guard log lines (rate limit).
const TAIL_GUARD_LOG_INTERVAL_MS: u64 = 5_000;

/// True when the live post-input tail guard should fire: `now_ms` is at least
/// [`MAX_LIVE_MOTION_TAIL_MS`] after the last wheel input timestamp. A clock
/// regression (negative delta) or a non-finite timestamp never fires the guard.
fn live_motion_tail_expired(now_ms: f64, last_wheel_ms: f64) -> bool {
    now_ms.is_finite()
        && last_wheel_ms.is_finite()
        && now_ms - last_wheel_ms >= MAX_LIVE_MOTION_TAIL_MS as f64
}

/// Rate limit for the tail-guard log line: the first drop is logged
/// immediately, later drops at most once per [`TAIL_GUARD_LOG_INTERVAL_MS`].
fn should_report_tail_guard(last_report_ms: Option<u64>, now_ms: u64) -> bool {
    last_report_ms.is_none_or(|last| now_ms.saturating_sub(last) >= TAIL_GUARD_LOG_INTERVAL_MS)
}

fn should_report_send_failures(last_report_ms: Option<u64>, now_ms: u64, unreported: u64) -> bool {
    unreported > 0
        && last_report_ms
            .is_none_or(|last| now_ms.saturating_sub(last) >= SEND_FAILURE_LOG_INTERVAL_MS)
}

/// Map the configured quick-scroll chord to the platform neutralized-wheel
/// modifier mask (0 = no modifiers to neutralize / plain wheel output).
pub(crate) fn quick_scroll_neutralize_mask(modifier: QuickScrollModifier) -> u32 {
    match modifier {
        QuickScrollModifier::None => 0,
        QuickScrollModifier::Ctrl => platform::NEUTRALIZE_CTRL,
        QuickScrollModifier::Alt => platform::NEUTRALIZE_ALT,
        QuickScrollModifier::Shift => platform::NEUTRALIZE_SHIFT,
        QuickScrollModifier::CtrlAlt => platform::NEUTRALIZE_CTRL | platform::NEUTRALIZE_ALT,
    }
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
    fn quick_scroll_modifier_maps_to_neutralize_mask() {
        assert_eq!(quick_scroll_neutralize_mask(QuickScrollModifier::None), 0);
        assert_eq!(
            quick_scroll_neutralize_mask(QuickScrollModifier::Ctrl),
            platform::NEUTRALIZE_CTRL
        );
        assert_eq!(
            quick_scroll_neutralize_mask(QuickScrollModifier::Alt),
            platform::NEUTRALIZE_ALT
        );
        assert_eq!(
            quick_scroll_neutralize_mask(QuickScrollModifier::Shift),
            platform::NEUTRALIZE_SHIFT
        );
        assert_eq!(
            quick_scroll_neutralize_mask(QuickScrollModifier::CtrlAlt),
            platform::NEUTRALIZE_CTRL | platform::NEUTRALIZE_ALT
        );
        // The constants are the documented distinct single-bit masks and
        // CtrlAlt is their OR.
        assert_eq!(platform::NEUTRALIZE_CTRL, 1);
        assert_eq!(platform::NEUTRALIZE_ALT, 2);
        assert_eq!(platform::NEUTRALIZE_SHIFT, 4);
        assert_ne!(platform::NEUTRALIZE_CTRL, platform::NEUTRALIZE_ALT);
        assert_ne!(platform::NEUTRALIZE_CTRL, platform::NEUTRALIZE_SHIFT);
        assert_ne!(platform::NEUTRALIZE_ALT, platform::NEUTRALIZE_SHIFT);
    }

    #[test]
    fn active_guard_clears_active_on_drop_even_unwinding() {
        let active = Arc::new(AtomicBool::new(true));
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            let _guard = ActiveGuard(active.clone());
            panic!("worker panic");
        }));
        assert!(result.is_err());
        assert!(
            !active.load(Ordering::Acquire),
            "engine worker Drop guard must clear active on panic unwind"
        );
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

    #[test]
    fn tick_sink_rebinds_from_dead_worker_to_new_channel() {
        // First engine worker: its receiver is dropped when the worker exits
        // (panic), exactly like the channel left behind by a dead worker.
        let (old_tx, old_rx) = std::sync::mpsc::channel::<EngineMsg>();
        let sink = EngineTickSink::new(old_tx);
        drop(old_rx);
        assert!(
            !sink.send_tick(1.0),
            "ticks to a dead worker's channel must report failure"
        );

        // Engine restarts on a fresh channel; rebinding the shared sink must
        // route the next tick to the new worker (and drop the old sender).
        let (new_tx, new_rx) = std::sync::mpsc::channel::<EngineMsg>();
        sink.rebind(new_tx);
        assert!(sink.is_bound());
        assert!(sink.send_tick(2.5), "tick must reach the new worker");
        match new_rx.try_recv() {
            Ok(EngineMsg::Tick(now)) => assert_eq!(now, 2.5),
            other => panic!("new worker must receive Tick(2.5), got {other:?}"),
        }

        // Clearing the sink on shutdown makes further ticks a cheap no-op.
        sink.clear();
        assert!(!sink.is_bound());
        assert!(!sink.send_tick(3.0));
    }

    #[test]
    fn bind_engine_channel_updates_hook_slot_and_pacer_sink_together() {
        let (first_tx, first_rx) = std::sync::mpsc::channel::<EngineMsg>();
        let mut wheel_tx = Some(first_tx);
        let sink = EngineTickSink::default();
        sink.rebind(wheel_tx.clone().expect("initial sender"));
        drop(first_rx);

        // Restart: both the hook-facing slot and the pacer sink move to the new
        // channel in one step, so the hook and the pacer address the same new
        // worker after a restart.
        let (new_tx, new_rx) = std::sync::mpsc::channel::<EngineMsg>();
        bind_engine_channel(&mut wheel_tx, &sink, new_tx);
        let hook_sender = wheel_tx.as_ref().expect("hook sender rebound");
        assert!(hook_sender.send(EngineMsg::Stop).is_ok());
        assert!(
            sink.send_tick(4.0),
            "pacer ticks must go to the same new channel as hook messages"
        );
        let mut got = Vec::new();
        while let Ok(msg) = new_rx.try_recv() {
            got.push(match msg {
                EngineMsg::Tick(t) => format!("tick:{t}"),
                EngineMsg::Stop => "stop".to_owned(),
                EngineMsg::Wheel(_) => "wheel".to_owned(),
            });
        }
        got.sort();
        assert_eq!(got, vec!["stop".to_owned(), "tick:4".to_owned()]);
    }

    #[test]
    fn live_motion_tail_guard_expires_only_after_the_cap() {
        let last = 10_000.0;
        assert!(!live_motion_tail_expired(last, last));
        assert!(!live_motion_tail_expired(
            last + MAX_LIVE_MOTION_TAIL_MS as f64 - 1.0,
            last
        ));
        assert!(live_motion_tail_expired(
            last + MAX_LIVE_MOTION_TAIL_MS as f64,
            last
        ));
        assert!(live_motion_tail_expired(last + 60_000.0, last));
        // Clock regression and non-finite timestamps never expire the tail.
        assert!(!live_motion_tail_expired(last - 1.0, last));
        assert!(!live_motion_tail_expired(f64::NAN, last));
        assert!(!live_motion_tail_expired(last + 10_000.0, f64::NAN));
        // The live cap is a small product bound (well below the 32 s ring
        // tails the library/oracle keeps).
        assert_eq!(MAX_LIVE_MOTION_TAIL_MS, 5_000);
    }

    #[test]
    fn tail_guard_log_is_rate_limited() {
        assert!(should_report_tail_guard(None, 1_000));
        assert!(!should_report_tail_guard(Some(1_000), 1_000));
        assert!(!should_report_tail_guard(
            Some(1_000),
            1_000 + TAIL_GUARD_LOG_INTERVAL_MS - 1
        ));
        assert!(should_report_tail_guard(
            Some(1_000),
            1_000 + TAIL_GUARD_LOG_INTERVAL_MS
        ));
        // Monotonic clock regression must neither panic nor log early.
        assert!(!should_report_tail_guard(Some(1_000), 500));
    }

    #[test]
    fn live_worker_drops_a_long_pending_tail_and_clears_active() {
        use smoothscroll_core::routing::{resolve_route, Axis, InputSource, Modifiers, RouteInput};
        use smoothscroll_core::settings::AppSettings;
        use std::sync::atomic::AtomicBool;
        use std::time::{Duration, Instant};

        let dir =
            std::env::temp_dir().join(format!("smoothscroll-engine-tail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let log_file = dir.join("smoothscroll.log");
        let shared = Shared::new(AppSettings::default(), None, dir.clone(), log_file.clone());

        let decision = resolve_route(
            &AppSettings::default(),
            &RouteInput {
                process_name: "chrome.exe",
                monitor_device_name: "\\\\.\\DISPLAY1",
                monitor_height_px: 1080.0,
                device_key: None,
                modifiers: Modifiers::default(),
                axis: Axis::Vertical,
                source: InputSource::Wheel,
                delta: 120,
                target_elevated: false,
                target_windows_app: false,
                os_reduce_motion: false,
                own_window: false,
            },
        );
        assert!(
            decision.capture,
            "test setup: default settings must capture a chrome wheel"
        );

        let (tx, rx) = std::sync::mpsc::channel();
        let active = Arc::new(AtomicBool::new(false));
        let handle = spawn_engine_worker(shared.clone(), rx, active.clone(), None)
            .expect("spawn test engine worker");
        let wheel = |at_ms: f64| {
            EngineMsg::Wheel(WheelJob {
                decision: decision.clone(),
                target: Arc::new(platform::AppTarget::default()),
                at_ms,
                raw_delta: 120,
                source: InputSource::Wheel,
                x: 0,
                y: 0,
            })
        };
        let wait_active = |want: bool| {
            let start = Instant::now();
            while active.load(Ordering::Acquire) != want {
                assert!(
                    start.elapsed() < Duration::from_secs(2),
                    "timed out waiting for active={want}"
                );
                std::thread::sleep(Duration::from_millis(1));
            }
        };

        // Wheel starts motion; a tick exactly 5 s after the wheel timestamp
        // must hit the guard before stepping (no stale SendInput output),
        // clear active, and log the drop.
        tx.send(wheel(1_000.0)).unwrap();
        wait_active(true);
        tx.send(EngineMsg::Tick(1_000.0 + MAX_LIVE_MOTION_TAIL_MS as f64))
            .unwrap();
        wait_active(false);

        // A second burst inside the log rate-limit window is dropped again
        // (active clears) but does not add a second log line.
        tx.send(wheel(2_000.0)).unwrap();
        wait_active(true);
        tx.send(EngineMsg::Tick(2_000.0 + MAX_LIVE_MOTION_TAIL_MS as f64))
            .unwrap();
        wait_active(false);

        tx.send(EngineMsg::Stop).unwrap();
        handle.join().unwrap();
        crate::config::flush_log();
        let text = std::fs::read_to_string(&log_file).unwrap_or_default();
        let tail_lines = text
            .lines()
            .filter(|line| line.contains("live motion tail dropped"))
            .count();
        assert_eq!(
            tail_lines, 1,
            "first drop must be logged, second rate-limited; log:\n{text}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
