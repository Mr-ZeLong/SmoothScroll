//! Unit tests for the runtime module (moved from the former inline test module).

use super::health::{
    foreground_cache_fresh, hook_liveness_paused, is_own_window_pid, RawHookStatus, RawHookTracker,
};
use super::settings::{persist_stats_if_changed, publish_routing_snapshot};
use super::snapshot::snapshot_unchanged;
use super::wake::{next_loop_wait_ms, LoopWaitInputs};
use super::*;
use crate::config;
use crate::shared::{RuntimeFile, Shared};
use smoothscroll_core::settings::AppSettings;
use smoothscroll_core::stats::DailyStats;

#[test]
fn own_window_pid_covers_runtime_and_ui_child() {
    assert!(is_own_window_pid(10, 10, 0));
    assert!(is_own_window_pid(20, 10, 20));
    assert!(!is_own_window_pid(30, 10, 20));
    // A zero UI-child PID must never make PID 0 / unknown match.
    assert!(!is_own_window_pid(0, 10, 0));
}

#[test]
fn raw_hook_tracker_reinstalls_only_after_confirmed_raw_only_activity() {
    // Idle: neither counter advances -> healthy, no synthetic probe needed.
    let mut tracker = RawHookTracker::new(10, 20);
    assert_eq!(tracker.observe(10, 20), RawHookStatus::Healthy);
    // Normal physical mouse input: Raw Input and hook callbacks advance
    // together (movement, buttons or wheel).
    assert_eq!(tracker.observe(14, 24), RawHookStatus::Healthy);
    // Raw Input arrives one tick before the hook callback for the same event:
    // suspect only, never an immediate reinstall (ordering race).
    assert_eq!(tracker.observe(16, 24), RawHookStatus::Suspect);
    assert_eq!(tracker.observe(16, 25), RawHookStatus::Healthy);
    // Raw Input advances and the hook count never catches up: reinstall on the
    // confirmed second tick. This covers a single physical wheel event that
    // moved no cursor while the hook was already gone.
    assert_eq!(tracker.observe(17, 25), RawHookStatus::Suspect);
    assert_eq!(tracker.observe(17, 25), RawHookStatus::Reinstall);
    // After a reinstall the tracker re-baselines on both counters.
    tracker.reset(30, 40);
    assert_eq!(tracker.observe(30, 40), RawHookStatus::Healthy);
    // Hook-only activity (own injected marker frames, foreign injected input)
    // does not advance Raw Input, and is healthy: injected output can never
    // mask or fake a physical-input liveness signal.
    assert_eq!(tracker.observe(30, 44), RawHookStatus::Healthy);
    // Multiple raw-only ticks in a row: suspect, then reinstall.
    assert_eq!(tracker.observe(31, 44), RawHookStatus::Suspect);
    assert_eq!(tracker.observe(32, 44), RawHookStatus::Reinstall);
}

#[test]
fn hook_liveness_pauses_for_elevated_or_unknown_foreground() {
    // UIPI: a medium-integrity WH_MOUSE_LL hook gets no callbacks for input
    // aimed at an elevated window, while Raw Input and the cursor still move.
    assert!(hook_liveness_paused(true, true));
    // Unresolved foreground (secure desktop / transition): unknown integrity.
    assert!(hook_liveness_paused(false, false));
    assert!(hook_liveness_paused(true, false));
    // Normal foreground: liveness detection runs.
    assert!(!hook_liveness_paused(false, true));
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
    // never pull the idle wait down to the 300 ms poll gate.
    let mut file = wait_inputs(now, false);
    file.file_due = now + Duration::from_millis(300);
    file.ui_due = now + Duration::from_millis(300);
    assert_eq!(next_loop_wait_ms(&file), 1000);
}

#[test]
fn ui_child_wait_stays_in_250_to_400_ms_window() {
    let now = Instant::now();
    // UI child open: wait is capped at 300 ms (inside the 250-400 ms UI
    // responsiveness window) even when all deadlines are far away.
    assert_eq!(next_loop_wait_ms(&wait_inputs(now, true)), 300);
    // The file-poll fallback and snapshot publish drive the wait when they
    // are due sooner than the 300 ms cap.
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
    assert_eq!(next_loop_wait_ms(&health), 300);
    // The UI foreground poll itself (300 ms) is the cap when nothing is sooner.
    let mut fg_far = wait_inputs(now, true);
    fg_far.foreground_due = now + Duration::from_millis(350);
    assert_eq!(next_loop_wait_ms(&fg_far), 300);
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
    // A dirty UI child keeps the 300 ms UI cap, which wins over a 500 ms
    // retry backoff ...
    let mut ui = wait_inputs(now, true);
    ui.retry_due = Some(now + Duration::from_millis(500));
    assert_eq!(next_loop_wait_ms(&ui), 300);
    // ... unless the retry deadline is due sooner than the cap.
    ui.retry_due = Some(now + Duration::from_millis(120));
    assert_eq!(next_loop_wait_ms(&ui), 120);
    // An already-overdue retry yields 1 ms (never 0 = busy spin).
    input.retry_due = Some(now - Duration::from_millis(5));
    assert_eq!(next_loop_wait_ms(&input), 1);
}

#[test]
fn ui_open_cadence_constants_are_300ms_and_idle_stays_1s() {
    assert_eq!(FILE_POLL_INTERVAL_UI, Duration::from_millis(300));
    assert_eq!(FOREGROUND_POLL_INTERVAL_UI, Duration::from_millis(300));
    assert_eq!(RUNTIME_SNAPSHOT_INTERVAL, Duration::from_millis(300));
    assert_eq!(UI_LOOP_MAX_WAIT_MS, 300);
    assert_eq!(IDLE_LOOP_MAX_WAIT_MS, 1000);
    assert_eq!(
        REDUCE_MOTION_POLL_INTERVAL_IDLE,
        Duration::from_millis(1000)
    );
    assert_eq!(STATS_SAVE_INTERVAL, Duration::from_millis(1000));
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
    // UI child: overdue deadlines and sub-millisecond remainders still clamp
    // to 1 ms, never 0 (no busy spin).
    let mut ui = wait_inputs(now, true);
    ui.file_due = now;
    ui.ui_due = now;
    ui.foreground_due = now;
    ui.health_due = now;
    assert_eq!(next_loop_wait_ms(&ui), 1);
    let mut ui_sub = wait_inputs(now, true);
    ui_sub.file_due = now + Duration::from_micros(400);
    assert_eq!(next_loop_wait_ms(&ui_sub), 1);
}

#[test]
fn foreground_cache_reuses_only_unchanged_nonzero_hwnd_within_ttl() {
    let hwnd = 0x1234;
    assert!(foreground_cache_fresh(hwnd, hwnd, Duration::from_millis(0)));
    assert!(foreground_cache_fresh(
        hwnd,
        hwnd,
        FOREGROUND_CACHE_TTL - Duration::from_millis(1)
    ));
    // Expired: resolve again.
    assert!(!foreground_cache_fresh(hwnd, hwnd, FOREGROUND_CACHE_TTL));
    assert!(!foreground_cache_fresh(
        hwnd,
        hwnd,
        FOREGROUND_CACHE_TTL + Duration::from_millis(1)
    ));
    // App switch / lock screen / secure desktop: HWND changes -> full resolve.
    assert!(!foreground_cache_fresh(
        0x5678,
        hwnd,
        Duration::from_millis(10)
    ));
    // Unknown foreground window: never cached.
    assert!(!foreground_cache_fresh(0, 0, Duration::from_millis(10)));
    assert!(!foreground_cache_fresh(0, hwnd, Duration::from_millis(10)));
}

#[test]
fn runtime_snapshot_skips_unchanged_and_rewrites_missing_or_changed() {
    let rf = RuntimeFile {
        app_process: "chrome.exe".to_owned(),
        app_display: "Chrome".to_owned(),
        hook_ok: true,
        pacer_label: "High-resolution timer · 160 Hz".to_owned(),
        ..RuntimeFile::default()
    };
    // First snapshot always writes; a missing/tampered file is rewritten even
    // when the state is unchanged.
    assert!(!snapshot_unchanged(None, &rf, true));
    assert!(!snapshot_unchanged(None, &rf, false));
    assert!(!snapshot_unchanged(Some(&rf), &rf, false));
    // Same structured snapshot + existing file: skip serialization and write.
    assert!(snapshot_unchanged(Some(&rf), &rf, true));
    // Any field change rewrites.
    let mut changed = rf.clone();
    changed.app_process = "feishu.exe".to_owned();
    assert!(!snapshot_unchanged(Some(&rf), &changed, true));
    let mut changed = rf.clone();
    changed.hook_ok = false;
    assert!(!snapshot_unchanged(Some(&rf), &changed, true));
    let mut changed = rf.clone();
    changed.os_reduce_motion = true;
    assert!(!snapshot_unchanged(Some(&rf), &changed, true));
    let mut changed = rf.clone();
    changed.pacer_label = "Compositor / VSync · 60 Hz".to_owned();
    assert!(!snapshot_unchanged(Some(&rf), &changed, true));
}

#[test]
fn routing_snapshot_publish_swaps_arc_without_mutating_old_readers() {
    let slot = RwLock::new(Arc::new(AppSettings::default()));
    let old_reader = slot.read().unwrap().clone();
    let mut next = AppSettings::default();
    next.enabled = !old_reader.enabled;
    let expected_enabled = next.enabled;
    publish_routing_snapshot(&slot, next);
    let published = slot.read().unwrap().clone();
    assert_eq!(published.enabled, expected_enabled);
    // A reader that already cloned the old Arc keeps its consistent snapshot.
    assert_eq!(old_reader.enabled, !expected_enabled);
    assert!(!Arc::ptr_eq(&old_reader, &published));
}

#[test]
fn stats_save_runs_only_on_revision_change_and_writes_exact_json() {
    let dir = std::env::temp_dir().join(format!("smoothscroll-stats-rev-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("temp dir");
    let path = dir.join("stats.json");
    let shared = Shared::new(
        AppSettings::default(),
        DailyStats::new("2026-12-19"),
        None,
        dir.clone(),
        dir.join("runtime.log"),
    );
    let mut last_rev = shared.stats_rev();

    // Unchanged revision: no write, even if a foreign file sits at the path.
    std::fs::write(&path, b"sentinel").unwrap();
    assert_eq!(persist_stats_if_changed(&shared, &path, last_rev), None);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "sentinel");

    // A mutation bumps the revision and persists exact pretty JSON.
    shared.record_output_key("chrome", 120, 500.0, 8.0);
    let rev = persist_stats_if_changed(&shared, &path, last_rev).expect("changed rev writes");
    assert_eq!(rev, last_rev + 1);
    last_rev = rev;
    let expected = serde_json::to_string_pretty(&shared.stats()).unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), expected);

    // Same revision again: early return, file untouched.
    std::fs::write(&path, b"sentinel-2").unwrap();
    assert_eq!(persist_stats_if_changed(&shared, &path, last_rev), None);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "sentinel-2");

    // Further mutations write again with the new exact content.
    shared.record_notch(2);
    let rev2 = persist_stats_if_changed(&shared, &path, last_rev).expect("second change writes");
    assert_eq!(rev2, last_rev + 1);
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        serde_json::to_string_pretty(&shared.stats()).unwrap()
    );
    let _ = std::fs::remove_dir_all(&dir);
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
