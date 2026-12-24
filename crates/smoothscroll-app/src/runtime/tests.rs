//! Unit tests for the runtime module (moved from the former inline test module).

use super::health::{
    foreground_cache_fresh, hook_liveness_paused, is_own_window_pid, RawHookStatus, RawHookTracker,
};
use super::settings::publish_routing_snapshot;
use super::snapshot::snapshot_unchanged;
use super::wake::{next_loop_wait_ms, LoopWaitInputs};
use super::*;
use crate::config;
use crate::shared::{RuntimeFile, UiLaunchOptions};
use smoothscroll_core::settings::AppSettings;

#[test]
fn own_window_pid_covers_runtime_and_ui_child() {
    assert!(is_own_window_pid(10, 10, 0));
    assert!(is_own_window_pid(20, 10, 20));
    assert!(!is_own_window_pid(30, 10, 20));
    // A zero UI-child PID must never make PID 0 / unknown match.
    assert!(!is_own_window_pid(0, 10, 0));
}

#[test]
fn single_instance_mutex_name_is_default_or_per_config_dir() {
    let default = config::default_config_dir();
    assert_eq!(single_instance_name(&default), "SmoothScrollNative");
    // A real custom dir gets its own mutex keyed by the same instance hash as
    // the tray class / wake events / settings lock.
    let custom = std::env::temp_dir().join(format!(
        "smoothscroll-test-single-instance-{}",
        std::process::id()
    ));
    let name = single_instance_name(&custom);
    assert_ne!(name, "SmoothScrollNative");
    assert!(name.starts_with("SmoothScrollNative_"));
    assert_eq!(name, single_instance_name(&custom.join(".")));
    assert_eq!(name, single_instance_name(&custom.join("sub").join("..")));
    assert_ne!(name, single_instance_name(&custom.with_extension("other")));
}

#[test]
fn explicit_empty_config_dir_is_rejected() {
    let mut args = Args::default();
    assert!(!empty_config_dir_requested(&args));
    args.config_dir = Some("C:\\scratch".into());
    assert!(!empty_config_dir_requested(&args));
    for empty in ["", "   ", "\t"] {
        args.config_dir = Some(empty.into());
        assert!(
            empty_config_dir_requested(&args),
            "explicit empty --config-dir {empty:?} must be rejected"
        );
    }
}

#[test]
fn autostart_reconciliation_skips_write_locked_or_corrupt_settings() {
    use AutostartAction::*;
    // Corrupt/unreadable/newer-schema settings are write-locked and
    // `start_with_os=false` is only the fallback default: never delete or
    // rewrite the Run entry from it.
    assert_eq!(autostart_action(true, false, false, true), SkipWriteLocked);
    assert_eq!(autostart_action(true, true, false, true), SkipWriteLocked);
    assert_eq!(autostart_action(true, true, true, false), SkipWriteLocked);
    // Clean settings keep the existing reconciliation behavior.
    assert_eq!(autostart_action(false, false, false, true), Disable);
    assert_eq!(autostart_action(false, false, true, true), Disable);
    assert_eq!(autostart_action(false, true, false, true), Enable);
    assert_eq!(autostart_action(false, true, false, false), Enable);
    assert_eq!(autostart_action(false, true, true, true), Noop);
    assert_eq!(autostart_action(false, false, false, false), Noop);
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
    // Longer health/display deadlines cannot extend the wait past the cap.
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
}

#[test]
fn wait_is_never_zero_and_tracks_due_deadlines() {
    let now = Instant::now();
    let mut input = wait_inputs(now, false);
    input.health_due = now + Duration::from_millis(1000);
    input.display_due = now + Duration::from_millis(900);
    assert_eq!(next_loop_wait_ms(&input), 900);
    // Everything overdue clamps to 1 ms, not 0.
    input.health_due = now;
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
fn named_wake_events_are_separate_cross_process_channels() {
    // Mirrors the runtime/UI-child wiring: both processes open handles to
    // the same two named events. Signaling the UI event wakes the child
    // waiter, signaling the main event wakes the runtime loop, and neither
    // signal leaks into the other channel.
    let dir = std::env::temp_dir().join(format!("smoothscroll-wake-events-{}", std::process::id()));
    let main_name = config::main_wake_event_name(&dir, 0x5eed_1234);
    let ui_name = config::ui_wake_event_name(&dir, 0x5eed_1234);
    let runtime_main = platform::WakeEvent::open_or_create(&main_name).expect("runtime main event");
    let runtime_ui = platform::WakeEvent::open_or_create(&ui_name).expect("runtime ui event");
    // The UI child opens its own handles to the same named events.
    let child_main = platform::WakeEvent::open_or_create(&main_name).expect("child main event");
    let child_ui = platform::WakeEvent::open_or_create(&ui_name).expect("child ui event");
    assert!(!runtime_main.wait(0));
    assert!(!child_ui.wait(0));
    // UI child -> runtime (settings save / quit): wakes the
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

#[test]
fn tray_tooltip_uses_localized_state_keys_and_plain_fallback() {
    let mut settings = AppSettings::default();
    settings.language = "en".to_owned();
    settings.enabled = true;
    assert_eq!(tray_tooltip(&settings), "SmoothScroll · ON");
    settings.enabled = false;
    assert_eq!(tray_tooltip(&settings), "SmoothScroll · OFF");
    // Localized state text (existing tray.status_on / tray.status_off keys).
    settings.language = "zh".to_owned();
    settings.enabled = true;
    assert_eq!(tray_tooltip(&settings), "SmoothScroll · 开");
    settings.enabled = false;
    assert_eq!(tray_tooltip(&settings), "SmoothScroll · 关");
    // Without the state suffix the tooltip stays the plain product name.
    settings.show_tray_icon_state = false;
    assert_eq!(tray_tooltip(&settings), "SmoothScroll");
}

#[test]
fn pacer_label_reports_actual_fallback_and_running_state() {
    use super::pacer::pacer_label;
    // Requested compositor and actually compositor-driven.
    assert_eq!(
        pacer_label(true, true, true, 60),
        "Compositor / VSync · 60 Hz"
    );
    // Timer mode.
    assert_eq!(
        pacer_label(false, false, true, 160),
        "High-resolution timer · 160 Hz"
    );
    // Requested compositor but the pacer is in its timer fallback: the label
    // must not claim "Compositor / VSync".
    let fallback = pacer_label(true, false, true, 60);
    assert!(
        fallback.contains("Timer fallback") && fallback.contains("60 Hz"),
        "{fallback}"
    );
    assert!(!fallback.contains("Compositor / VSync"), "{fallback}");
    // Pacer thread not running: never claim an active mode.
    let down = pacer_label(true, false, false, 60);
    assert!(down.contains("Pacer unavailable"), "{down}");
    assert!(!down.contains("Compositor / VSync"), "{down}");
    assert!(!down.contains("High-resolution timer"), "{down}");
}

#[test]
fn hotkey_retry_backoff_starts_at_5s_and_caps_at_60s() {
    use super::settings::hotkey_retry_backoff;
    assert_eq!(hotkey_retry_backoff(1), Duration::from_secs(5));
    assert_eq!(hotkey_retry_backoff(2), Duration::from_secs(10));
    assert_eq!(hotkey_retry_backoff(3), Duration::from_secs(20));
    assert_eq!(hotkey_retry_backoff(4), Duration::from_secs(40));
    assert_eq!(hotkey_retry_backoff(5), Duration::from_secs(60));
    assert_eq!(hotkey_retry_backoff(50), Duration::from_secs(60));
}

#[test]
fn empty_accelerator_is_an_intentional_disabled_hotkey() {
    use super::settings::hotkey_effective;
    assert!(hotkey_effective(true, "Ctrl+Alt+S"));
    assert!(hotkey_effective(true, "  Ctrl+Alt+S  "));
    // Empty/whitespace accelerator = disabled even when enabled=true; this is
    // an intentional state (no retry, hotkey_ok=false), not a failure.
    assert!(!hotkey_effective(true, ""));
    assert!(!hotkey_effective(true, "   "));
    assert!(!hotkey_effective(false, "Ctrl+Alt+S"));
    assert!(!hotkey_effective(false, ""));
}

#[test]
fn engine_thread_liveness_detects_finished_worker() {
    use super::health::engine_thread_needs_restart;
    assert!(!engine_thread_needs_restart(None));
    let (tx, rx) = std::sync::mpsc::channel::<()>();
    let live = std::thread::spawn(move || {
        let _ = rx.recv();
    });
    assert!(
        !engine_thread_needs_restart(Some(&live)),
        "a live worker thread must not be restarted"
    );
    tx.send(()).unwrap();
    live.join().unwrap();
    let done = std::thread::spawn(|| {});
    while !done.is_finished() {
        std::thread::yield_now();
    }
    assert!(
        engine_thread_needs_restart(Some(&done)),
        "a finished engine worker must be detected as dead"
    );
    done.join().unwrap();
}

#[test]
fn parent_liveness_lock_is_released_only_when_the_runtime_guard_drops() {
    use super::ui_child::parent_liveness_lock_released;
    let dir = std::env::temp_dir().join(format!("smoothscroll-parent-lock-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let lock_path = dir.join(config::parent_runtime_lock_name(0xabc));
    assert!(lock_path
        .file_name()
        .unwrap()
        .to_string_lossy()
        .starts_with("runtime-parent-"));
    let guard = platform::acquire_file_lock(&lock_path, Duration::from_millis(200))
        .expect("runtime holds the parent-liveness lock");
    // While the runtime holds the lock the child watchdog sees it as alive
    // (regardless of what a PID check would say).
    assert!(!parent_liveness_lock_released(&lock_path));
    // Hard-kill simulation: dropping the guard releases the byte-range lock;
    // the child's next poll can acquire the sentinel and closes the window.
    drop(guard);
    assert!(parent_liveness_lock_released(&lock_path));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn second_instance_options_forward_navigation_and_window_flags() {
    let mut args = Args::default();
    assert_eq!(second_instance_options(&args), UiLaunchOptions::default());
    args.tab = Some("apps".to_owned());
    args.scroll = 240.0;
    args.topmost = true;
    args.no_auto_close = true;
    let options = second_instance_options(&args);
    assert_eq!(options.tab.as_deref(), Some("apps"));
    assert_eq!(options.scroll, Some(240.0));
    assert!(options.topmost && options.no_auto_close);
    // `--scroll 0` / negative keeps the default (no forwarded scroll).
    args.scroll = 0.0;
    assert_eq!(second_instance_options(&args).scroll, None);
    args.scroll = -5.0;
    assert_eq!(second_instance_options(&args).scroll, None);
}

#[test]
fn stale_second_instance_requests_are_discarded_but_fresh_and_future_skew_kept() {
    use super::ui_child::second_instance_request_is_stale;
    let now = std::time::SystemTime::now();
    assert!(second_instance_request_is_stale(
        now - Duration::from_secs(20),
        now
    ));
    assert!(!second_instance_request_is_stale(
        now - Duration::from_secs(2),
        now
    ));
    // A mtime slightly in the future (clock skew / coarse timestamps) is not
    // treated as stale: `duration_since` would error, which must not discard.
    assert!(!second_instance_request_is_stale(
        now + Duration::from_secs(5),
        now
    ));
}
