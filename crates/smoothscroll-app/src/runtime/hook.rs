//! Low-level mouse hook installation, health bookkeeping and the hook callback
//! that resolves routing and forwards captured wheel jobs to the engine worker.

use smoothscroll_core::routing::{
    classify_input_source, resolve_route_indexed, RouteDecision, RouteInput,
};
use smoothscroll_platform::RawWheelEvent;

use crate::engine_worker::WheelJob;

use super::health::is_own_window_pid;
use super::*;

impl Runtime {
    /// Install (or reinstall) the low-level mouse hook using the exact same
    /// routing/pid/allow-injected closures each time. Stops any previous hook
    /// first: if the OS silently removed the hook the old thread is still alive
    /// and would otherwise trip `HOOK_ACTIVE` in `spawn_mouse_hook`.
    pub(super) fn install_hook(&mut self, reason: &str) {
        if let Some(old) = self.hook.take() {
            old.stop();
        }
        let Some(wheel_tx) = self.wheel_tx.clone() else {
            return;
        };
        let routing = self.routing.clone();
        let os_reduce = self.os_reduce.clone();
        let allow_injected = self.args.allow_injected
            || std::env::var("SMOOTHSCROLL_ALLOW_INJECTED").is_ok_and(|v| v == "1");
        let own_pid = std::process::id();
        let diag = self.shared.clone();
        let ui_pid = self.ui_child_pid.clone();
        let hook_result = platform::spawn_mouse_hook(move |event: RawWheelEvent| {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                hook_callback(
                    event,
                    &routing,
                    &os_reduce,
                    allow_injected,
                    own_pid,
                    &ui_pid,
                    &wheel_tx,
                    &diag,
                )
            }))
            .unwrap_or(false)
        });
        self.hook_last_install = Instant::now();
        self.hook_stall_checks = 0;
        self.last_hook_event_count = platform::hook_event_count();
        self.last_cursor_pos = platform::cursor_position();
        self.raw_hook_liveness.reset(
            platform::raw_mouse_activity_count(),
            self.last_hook_event_count,
        );
        match hook_result {
            Ok(hook) => {
                self.hook = Some(hook);
                self.shared.set_runtime(|r| {
                    r.hook_ok = true;
                    r.hook_error = None;
                });
                if reason == "startup" {
                    self.paths.log("mouse hook installed");
                } else {
                    self.hook_last_reinstall = Instant::now();
                    self.paths
                        .log(&format!("mouse hook reinstalled ({reason})"));
                }
            }
            Err(err) => {
                self.hook = None;
                self.paths
                    .log(&format!("mouse hook failed ({reason}): {err}"));
                self.shared.set_runtime(|r| {
                    r.hook_ok = false;
                    r.hook_error = Some(err);
                });
            }
        }
    }
}

/// Runs on the low-level hook thread. Must stay fast and never leak the raw
/// physical event unless it is explicitly captured.
#[allow(
    clippy::too_many_arguments,
    reason = "hook callback receives shared runtime state and channel handles directly to avoid allocation on the low-level hook thread"
)]
fn hook_callback(
    event: RawWheelEvent,
    routing: &Arc<RwLock<Arc<RoutingSnapshot>>>,
    os_reduce: &Arc<AtomicBool>,
    allow_injected: bool,
    own_pid: u32,
    ui_child_pid: &Arc<AtomicU32>,
    wheel_tx: &Sender<EngineMsg>,
    diag: &Shared,
) -> bool {
    // Our own injected output must always reach the target application.
    if event.extra_info == OWN_MARKER {
        return false;
    }
    if event.injected && !allow_injected {
        return false;
    }
    // `--allow-injected` lets tests drive the full pipeline with SendInput;
    // injected events do not carry a resolved target, so resolve under cursor.
    // Move the shared target out of the event instead of cloning it: the
    // remaining `event.*` fields read below are Copy or borrowed, so no clone
    // is needed (and the target's strings are never copied on the hook thread).
    let target: Arc<platform::AppTarget> = match event.target {
        Some(target) => target,
        None if event.injected && allow_injected => match platform::app_under_cursor() {
            Some(target) => Arc::new(target),
            None => return false,
        },
        None => return false,
    };
    let source = classify_input_source(event.delta, event.touchpad_device);
    // The on-demand UI is a child process with its own PID: treat both the
    // runtime PID and the live UI-child PID as "own window" so wheels over
    // settings/tray panel always pass through (routing also checks own_window).
    let ui_pid = ui_child_pid.load(Ordering::Acquire);
    let own_window = is_own_window_pid(target.pid, own_pid, ui_pid);
    let os_reduce_motion = os_reduce.load(Ordering::Relaxed);
    let decision: RouteDecision = {
        // Clone the routing snapshot Arc under a short read lock; indexed
        // routing runs on it without holding the lock, so a concurrent settings
        // write (UI save / hotkey toggle) never blocks the hook thread, and the
        // precomputed index avoids per-event profile/app scans (audit F4).
        let snapshot = routing.read().unwrap_or_else(|p| p.into_inner()).clone();
        let input = RouteInput {
            process_name: &target.process_name,
            monitor_device_name: &target.monitor_device,
            monitor_height_px: target.monitor_height_px,
            device_key: event.device_key.as_deref(),
            modifiers: event.modifiers,
            axis: event.axis,
            source,
            delta: event.delta,
            target_elevated: target.is_elevated,
            target_windows_app: target.is_windows_app,
            os_reduce_motion,
            own_window,
        };
        resolve_route_indexed(&snapshot.settings, &snapshot.index, &input)
    };
    if !decision.capture {
        if allow_injected && event.injected {
            diag.log(&format!(
                "wheel raw={} not captured pass={:?} target={} enabled={}",
                event.delta,
                decision.pass,
                target.process_name,
                {
                    routing
                        .read()
                        .unwrap_or_else(|p| p.into_inner())
                        .settings
                        .enabled
                }
            ));
        }
        return false;
    }
    wheel_tx
        .send(EngineMsg::Wheel(WheelJob {
            decision,
            target,
            at_ms: event.time_ms as f64,
            raw_delta: event.delta,
            source,
            x: event.x,
            y: event.y,
        }))
        .is_ok()
}
