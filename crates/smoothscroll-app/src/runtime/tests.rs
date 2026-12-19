//! Unit tests for the runtime module (moved from the former inline test module).

use super::health::is_own_window_pid;
use super::wake::{next_loop_wait_ms, LoopWaitInputs};
use super::*;
use crate::config;

#[test]
fn own_window_pid_covers_runtime_and_ui_child() {
    assert!(is_own_window_pid(10, 10, 0));
    assert!(is_own_window_pid(20, 10, 20));
    assert!(!is_own_window_pid(30, 10, 20));
    // A zero UI-child PID must never make PID 0 / unknown match.
    assert!(!is_own_window_pid(0, 10, 0));
}

#[test]
fn save_retry_backoff_is_sane() {
    assert_eq!(config::save_retry_backoff(1), Duration::from_millis(500));
    assert_eq!(config::save_retry_backoff(2), Duration::from_millis(1000));
    assert_eq!(config::save_retry_backoff(99), Duration::from_millis(8000));
}

fn wait_inputs(now: Instant, ui_child: bool) -> LoopWaitInputs {
    let far = now + Duration::from_secs(30);
    LoopWaitInputs {
        now,
        ui_child,
        health_due: far,
        display_due: far,
        stats_due: far,
        foreground_due: far,
        file_due: far,
        ui_due: far,
        retry_due: None,
    }
}

#[test]
fn idle_tray_only_wait_is_capped_at_one_second() {
    let now = Instant::now();
    // Idle tray-only: every check far away -> the 1000 ms idle ceiling.
    assert_eq!(next_loop_wait_ms(&wait_inputs(now, false)), 1000);
    // A periodic check due before the ceiling shortens the wait to its
    // exact deadline (health / display / foreground).
    let mut health = wait_inputs(now, false);
    health.health_due = now + Duration::from_millis(700);
    assert_eq!(next_loop_wait_ms(&health), 700);
    let mut display = wait_inputs(now, false);
    display.display_due = now + Duration::from_millis(250);
    assert_eq!(next_loop_wait_ms(&display), 250);
    let mut fg = wait_inputs(now, false);
    fg.foreground_due = now + Duration::from_millis(400);
    assert_eq!(next_loop_wait_ms(&fg), 400);
    // File/snapshot deadlines are UI-child-only fallbacks: tray-only they
    // never pull the idle wait down to the 150 ms poll gate.
    let mut file = wait_inputs(now, false);
    file.file_due = now + Duration::from_millis(150);
    file.ui_due = now + Duration::from_millis(150);
    assert_eq!(next_loop_wait_ms(&file), 1000);
}

#[test]
fn ui_child_wait_stays_in_100_to_250_ms_window() {
    let now = Instant::now();
    // UI child open: wait is capped at 150 ms (inside the 100-250 ms UI
    // responsiveness window) even when all deadlines are far away.
    assert_eq!(next_loop_wait_ms(&wait_inputs(now, true)), 150);
    // The file-poll fallback and snapshot publish drive the wait when they
    // are due sooner than the 150 ms cap.
    let mut file = wait_inputs(now, true);
    file.file_due = now + Duration::from_millis(40);
    assert_eq!(next_loop_wait_ms(&file), 40);
    let mut snapshot = wait_inputs(now, true);
    snapshot.ui_due = now + Duration::from_millis(90);
    assert_eq!(next_loop_wait_ms(&snapshot), 90);
    let mut fg = wait_inputs(now, true);
    fg.foreground_due = now + Duration::from_millis(120);
    assert_eq!(next_loop_wait_ms(&fg), 120);
    // Longer health/stats deadlines cannot extend the wait past the cap.
    let mut health = wait_inputs(now, true);
    health.health_due = now + Duration::from_millis(500);
    assert_eq!(next_loop_wait_ms(&health), 150);
}

#[test]
fn dirty_retry_deadline_shortens_wait_and_is_clamped() {
    let now = Instant::now();
    // First backoff (500 ms) in tray-only idle: retry exactly at the
    // deadline instead of waiting the full 1 s idle tick.
    let mut input = wait_inputs(now, false);
    input.retry_due = Some(now + Duration::from_millis(500));
    assert_eq!(next_loop_wait_ms(&input), 500);
    // Retry deadline beyond the idle ceiling: wake at most every 1 s and
    // retry on the first wake at/after the deadline.
    input.retry_due = Some(now + Duration::from_millis(8000));
    assert_eq!(next_loop_wait_ms(&input), 1000);
    // A dirty UI child keeps the 150 ms UI cap, which wins over a 500 ms
    // retry backoff ...
    let mut ui = wait_inputs(now, true);
    ui.retry_due = Some(now + Duration::from_millis(500));
    assert_eq!(next_loop_wait_ms(&ui), 150);
    // ... unless the retry deadline is due sooner than the cap.
    ui.retry_due = Some(now + Duration::from_millis(120));
    assert_eq!(next_loop_wait_ms(&ui), 120);
    // An already-overdue retry yields 1 ms (never 0 = busy spin).
    input.retry_due = Some(now - Duration::from_millis(5));
    assert_eq!(next_loop_wait_ms(&input), 1);
}

#[test]
fn wait_is_never_zero_and_tracks_stats_deadline() {
    let now = Instant::now();
    let mut input = wait_inputs(now, false);
    input.health_due = now + Duration::from_millis(1000);
    input.stats_due = now + Duration::from_millis(900);
    assert_eq!(next_loop_wait_ms(&input), 900);
    // Everything overdue clamps to 1 ms, not 0.
    input.health_due = now;
    input.stats_due = now;
    input.display_due = now;
    input.foreground_due = now;
    assert_eq!(next_loop_wait_ms(&input), 1);
    // A sub-millisecond remainder rounds up (1 ms for 0.4 ms, 2 ms for
    // 1.4 ms) so the loop never wakes before the deadline.
    let mut sub = wait_inputs(now, false);
    sub.health_due = now + Duration::from_micros(400);
    assert_eq!(next_loop_wait_ms(&sub), 1);
    sub.health_due = now + Duration::from_micros(1400);
    assert_eq!(next_loop_wait_ms(&sub), 2);
}

#[test]
fn named_wake_events_are_separate_cross_process_channels() {
    // Mirrors the runtime/UI-child wiring: both processes open handles to
    // the same two named events. Signaling the UI event wakes the child
    // waiter, signaling the main event wakes the runtime loop, and neither
    // signal leaks into the other channel.
    let dir = std::env::temp_dir().join(format!("smoothscroll-wake-events-{}", std::process::id()));
    let main_name = config::main_wake_event_name(&dir);
    let ui_name = config::ui_wake_event_name(&dir);
    let runtime_main = platform::WakeEvent::open_or_create(&main_name).expect("runtime main event");
    let runtime_ui = platform::WakeEvent::open_or_create(&ui_name).expect("runtime ui event");
    // The UI child opens its own handles to the same named events.
    let child_main = platform::WakeEvent::open_or_create(&main_name).expect("child main event");
    let child_ui = platform::WakeEvent::open_or_create(&ui_name).expect("child ui event");
    assert!(!runtime_main.wait(0));
    assert!(!child_ui.wait(0));
    // UI child -> runtime (settings save / stats reset / quit): wakes the
    // runtime wait, never the UI child's own waiter.
    child_main.signal();
    assert!(
        !child_ui.wait(0),
        "a main wake signal must not wake the UI waiter"
    );
    assert!(
        runtime_main.wait(1000),
        "runtime must wake when the UI child signals the main event"
    );
    assert!(!runtime_main.wait(0), "auto-reset consumes the signal");
    // Runtime -> UI child (snapshot change / forwarded request): wakes the
    // UI waiter, which returns to waiting for the next change.
    runtime_ui.signal();
    assert!(
        !runtime_main.wait(0),
        "a UI wake signal must not wake the runtime loop"
    );
    assert!(
        child_ui.wait(1000),
        "UI child must wake when the runtime signals the UI event"
    );
    assert!(!child_ui.wait(0));
    // A signal emitted before the child's waiter starts is remembered
    // (auto-reset event stays signaled until consumed): no lost wakeup.
    runtime_ui.signal();
    let late_child = platform::WakeEvent::open_or_create(&ui_name).expect("late child ui");
    assert!(
        late_child.wait(1000),
        "pre-wait signal must not be lost for a late waiter"
    );
}
