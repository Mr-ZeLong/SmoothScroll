//! Unit tests for the runtime module (moved from the former inline test module).

use super::health::{
    foreground_cache_fresh, hook_liveness_paused, is_own_window_pid, raw_reinstall_decision,
    HookReinstallDecision, RawHookStatus, RawHookTracker,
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
fn cursor_movement_requires_raw_activity_to_count_as_hook_stall() {
    // A programmatic cursor warp (`SetCursorPos`) moves the cursor without
    // any physical Raw Input event; it must not be treated as a dead hook.
    let mut tracker = RawHookTracker::new(10, 20);
    assert!(!tracker.raw_advanced(10));
    assert!(tracker.raw_advanced(11));
    assert_eq!(tracker.observe(11, 20), RawHookStatus::Suspect);
    assert!(!tracker.raw_advanced(11));
}

#[test]
fn raw_only_reinstall_is_confirmed_by_probe_or_elevated_cursor_target() {
    assert_eq!(
        raw_reinstall_decision(RawHookStatus::Healthy, false, false),
        HookReinstallDecision::None
    );
    assert_eq!(
        raw_reinstall_decision(RawHookStatus::Suspect, false, false),
        HookReinstallDecision::None
    );
    // No probe answer and a normal cursor target: the hook is really gone.
    assert_eq!(
        raw_reinstall_decision(RawHookStatus::Reinstall, false, false),
        HookReinstallDecision::Reinstall
    );
    // A swallowing foreign hook / invisible touchpad stream: our marker probe
    // round-trips, so do not churn the hook.
    assert_eq!(
        raw_reinstall_decision(RawHookStatus::Reinstall, true, false),
        HookReinstallDecision::FalsePositive
    );
    // UIPI over an elevated target under the cursor: the marker probe itself
    // can be blocked, so elevation is enough to treat it as a false positive.
    assert_eq!(
        raw_reinstall_decision(RawHookStatus::Reinstall, false, true),
        HookReinstallDecision::FalsePositive
    );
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
fn runtime_file_restores_app_target_monitor_and_flags() {
    use crate::shared::Shared;
    let shared = Shared::new(
        AppSettings::default(),
        None,
        std::path::PathBuf::from("."),
        std::path::PathBuf::from("."),
    );
    let rf = RuntimeFile {
        app_process: "chrome.exe".to_owned(),
        app_display: "Chrome".to_owned(),
        app_monitor_device: "\\\\.\\DISPLAY2".to_owned(),
        app_is_elevated: true,
        app_is_windows_app: true,
        ..RuntimeFile::default()
    };
    apply_runtime_file(&shared, &rf);
    {
        let inner = shared.lock();
        let app = inner.current_app.as_ref().expect("current app restored");
        assert_eq!(app.process_name, "chrome.exe");
        assert_eq!(app.display_name, "Chrome");
        assert_eq!(app.monitor_device, "\\\\.\\DISPLAY2");
        assert!(app.is_elevated);
        assert!(app.is_windows_app);
    }
    // Empty process clears the app row (other fields stay unused).
    let cleared = RuntimeFile::default();
    apply_runtime_file(&shared, &cleared);
    assert!(shared.lock().current_app.is_none());
}

#[test]
fn routing_snapshot_publish_swaps_arc_without_mutating_old_readers() {
    let slot = RwLock::new(Arc::new(RoutingSnapshot::from_settings(
        AppSettings::default(),
    )));
    let old_reader = slot.read().unwrap().clone();
    let next = AppSettings {
        enabled: !old_reader.settings.enabled,
        ..AppSettings::default()
    };
    let expected_enabled = next.enabled;
    publish_routing_snapshot(&slot, next);
    let published = slot.read().unwrap().clone();
    assert_eq!(published.settings.enabled, expected_enabled);
    // A reader that already cloned the old Arc keeps its consistent snapshot.
    assert_eq!(old_reader.settings.enabled, !expected_enabled);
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
    let mut settings = AppSettings {
        language: "en".to_owned(),
        enabled: true,
        ..AppSettings::default()
    };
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
    // A missing handle means the worker never started (startup thread-spawn
    // failure) or the last restart attempt failed: the health tick must retry
    // starting it (audit R-5), never panic or stay permanently dead.
    assert!(
        engine_thread_needs_restart(None),
        "a missing/never-started engine worker must be (re)started by the health tick"
    );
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

#[test]
fn second_launch_waits_out_shutdown_marker_then_forwards() {
    use super::{second_launch_wait_step, SecondLaunchWait, SHUTDOWN_WAIT_MAX};
    // Marker present (a runtime is in shutdown cleanup): keep retrying the
    // single-instance mutex inside the wait budget so this launch becomes the
    // next runtime instead of writing a request to a dying instance that has
    // stopped polling (audit P2-8).
    assert_eq!(
        second_launch_wait_step(true, Duration::ZERO, SHUTDOWN_WAIT_MAX),
        SecondLaunchWait::Retry
    );
    assert_eq!(
        second_launch_wait_step(
            true,
            SHUTDOWN_WAIT_MAX - Duration::from_millis(1),
            SHUTDOWN_WAIT_MAX
        ),
        SecondLaunchWait::Retry
    );
    // Budget exhausted (e.g. cleanup hung): stop waiting and fall back to the
    // old best-effort forwarding path.
    assert_eq!(
        second_launch_wait_step(true, SHUTDOWN_WAIT_MAX, SHUTDOWN_WAIT_MAX),
        SecondLaunchWait::Forward
    );
    assert_eq!(
        second_launch_wait_step(
            true,
            SHUTDOWN_WAIT_MAX + Duration::from_secs(1),
            SHUTDOWN_WAIT_MAX
        ),
        SecondLaunchWait::Forward
    );
    // No marker: the mutex is held by a live runtime (or by nobody after a
    // crash, in which case the initial acquire already succeeded): forward.
    assert_eq!(
        second_launch_wait_step(false, Duration::ZERO, SHUTDOWN_WAIT_MAX),
        SecondLaunchWait::Forward
    );
    assert_eq!(
        second_launch_wait_step(false, Duration::from_millis(10), SHUTDOWN_WAIT_MAX),
        SecondLaunchWait::Forward
    );
}

#[test]
fn startup_launch_options_are_consumed_by_the_first_open() {
    // Runtime startup args become one-shot pending launch options; the first
    // UI open merges them and consumes them, so later tray opens are default
    // (audit P2-7).
    let args = Args {
        tab: Some("apps".to_owned()),
        scroll: 120.0,
        topmost: true,
        no_auto_close: true,
        ..Args::default()
    };
    let mut pending = second_instance_options(&args);
    let first = UiLaunchOptions::resolve(&mut pending, &UiLaunchOptions::default());
    assert_eq!(
        first
            .spawn_args()
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        vec![
            "--topmost",
            "--no-auto-close",
            "--tab",
            "apps",
            "--scroll",
            "120"
        ]
    );
    assert!(pending.is_default(), "startup options must be consumed");
    let second = UiLaunchOptions::resolve(&mut pending, &UiLaunchOptions::default());
    assert_eq!(
        second
            .spawn_args()
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
        vec!["--tab", "scroll"],
        "subsequent opens must carry no sticky flags"
    );
}

#[test]
fn parent_gone_watchdog_waits_for_close_save_then_forces_failure_exit() {
    use super::ui_child::{
        parent_gone_watchdog_step, WatchdogDecision, WATCHDOG_GRACE_MAX, WATCHDOG_PARENT_POLL,
    };
    // UI still closing/flushing: keep waiting inside the grace budget; never
    // force-exit mid-save (audit P2-12).
    assert_eq!(
        parent_gone_watchdog_step(false, Duration::ZERO, WATCHDOG_GRACE_MAX),
        WatchdogDecision::KeepWaiting
    );
    assert_eq!(
        parent_gone_watchdog_step(
            false,
            WATCHDOG_GRACE_MAX - Duration::from_millis(1),
            WATCHDOG_GRACE_MAX
        ),
        WatchdogDecision::KeepWaiting
    );
    // Grace budget exhausted while the UI is still alive: force a failure exit
    // so a stuck close path is visible instead of looking like clean status 0.
    assert_eq!(
        parent_gone_watchdog_step(false, WATCHDOG_GRACE_MAX, WATCHDOG_GRACE_MAX),
        WatchdogDecision::ForceExit
    );
    assert_eq!(
        parent_gone_watchdog_step(
            false,
            WATCHDOG_GRACE_MAX + Duration::from_secs(1),
            WATCHDOG_GRACE_MAX
        ),
        WatchdogDecision::ForceExit
    );
    // The UI loop finished (normal close/flush/exit path): watchdog stands
    // down even if the budget also elapsed.
    assert_eq!(
        parent_gone_watchdog_step(true, Duration::ZERO, WATCHDOG_GRACE_MAX),
        WatchdogDecision::UiExited
    );
    assert_eq!(
        parent_gone_watchdog_step(true, WATCHDOG_GRACE_MAX, WATCHDOG_GRACE_MAX),
        WatchdogDecision::UiExited
    );
    // The grace must comfortably cover the bounded close-time save + log flush.
    assert!(WATCHDOG_GRACE_MAX >= Duration::from_secs(5));
    // R-6/R-7: the parent-liveness poll is short so the child notices the
    // released parent lock promptly and starts its close/save path well inside
    // cleanup's bounded `UI_GRACEFUL_CLOSE_WAIT`; the cleanup wait in turn stays
    // below the watchdog's own hard grace (so a stuck child is force-exited on
    // the child side even if the parent were gone without killing it).
    assert!(
        WATCHDOG_PARENT_POLL <= Duration::from_millis(300),
        "parent-liveness polling must be prompt for graceful shutdown"
    );
    assert!(
        WATCHDOG_PARENT_POLL * 4 < UI_GRACEFUL_CLOSE_WAIT,
        "cleanup's graceful wait must leave the watchdog several poll cycles to react"
    );
    assert!(
        UI_GRACEFUL_CLOSE_WAIT < WATCHDOG_GRACE_MAX,
        "cleanup should kill a stuck child before the watchdog's own 8 s grace"
    );
}

#[test]
fn second_launch_waits_out_shutdown_marker_then_acquires_mutex() {
    // Integration-level check of the P2-8 wait loop: a "runtime" holds the
    // single-instance mutex, has written its shutting-down marker, and releases
    // shortly after. A second launch must wait for the mutex and then acquire
    // it (starting its own runtime) instead of giving up and writing a request
    // to the dying instance.
    let dir =
        std::env::temp_dir().join(format!("smoothscroll-shutdown-wait-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let paths = config::AppPaths::resolve(Some(dir.to_str().unwrap()));
    config::write_shutting_down_marker(&dir, 0xabc).unwrap();
    let held = platform::acquire_single_instance(&single_instance_name(&dir))
        .expect("test holds the instance mutex");
    let release = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(150));
        drop(held);
    });
    let started = Instant::now();
    let acquired = acquire_single_instance_or_wait(&paths);
    release.join().unwrap();
    let elapsed = started.elapsed();
    assert!(
        matches!(acquired, SingleInstanceGuard::Acquired(_)),
        "second launch must start its own runtime once the shutting-down runtime releases the mutex"
    );
    assert!(
        elapsed >= Duration::from_millis(100),
        "it must have waited for the holder to finish cleanup (took {elapsed:?})"
    );
    assert!(
        elapsed < SHUTDOWN_WAIT_MAX + Duration::from_secs(1),
        "wait must stay bounded by the shutdown budget (took {elapsed:?})"
    );
    drop(acquired);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn second_launch_forwards_immediately_without_shutdown_marker() {
    // A live runtime that is not shutting down (no marker) must still get a
    // forwarded request without any shutdown wait.
    let dir =
        std::env::temp_dir().join(format!("smoothscroll-shutdown-live-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let paths = config::AppPaths::resolve(Some(dir.to_str().unwrap()));
    let held = platform::acquire_single_instance(&single_instance_name(&dir))
        .expect("test holds the instance mutex");
    let started = Instant::now();
    let acquired = acquire_single_instance_or_wait(&paths);
    let elapsed = started.elapsed();
    assert!(
        matches!(acquired, SingleInstanceGuard::Forward),
        "a live runtime must be forwarded to, not waited out"
    );
    assert!(
        elapsed < Duration::from_millis(500),
        "no shutdown marker must mean no wait (took {elapsed:?})"
    );
    drop(held);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn instance_acquire_action_classifies_three_way_status() {
    use super::{instance_acquire_action, InstanceAcquireAction};
    // AlreadyRunning: wait out a shutting-down holder or forward to a live one.
    assert_eq!(
        instance_acquire_action(&platform::SingleInstanceAcquire::AlreadyRunning),
        InstanceAcquireAction::WaitOrForward
    );
    // Mutex-creation error: never mistaken for another instance; start without
    // the guard and never write a second-instance request (audit P3 tri-state).
    assert_eq!(
        instance_acquire_action(&platform::SingleInstanceAcquire::Error(
            "CreateMutexW failed: access denied".to_owned()
        )),
        InstanceAcquireAction::StartWithoutGuard
    );
    // A real Acquired status from a unique test mutex maps to StartOwned.
    let name = format!("SmoothScrollRuntimeTriStateTest_{}", std::process::id());
    let status = platform::acquire_single_instance_status(&name);
    assert_eq!(
        instance_acquire_action(&status),
        InstanceAcquireAction::StartOwned
    );
    drop(status);
}

#[test]
fn hotkey_attempt_outcome_treats_unavailable_service_as_terminal() {
    use super::settings::{hotkey_attempt_outcome, HotkeyAttemptOutcome};
    // Unavailable service: terminal (no 5..60 s retry loop), regardless of the
    // placeholder error text.
    assert_eq!(
        hotkey_attempt_outcome(false, &Ok(())),
        HotkeyAttemptOutcome::ServiceUnavailable
    );
    assert_eq!(
        hotkey_attempt_outcome(false, &Err("hotkey service unavailable".to_owned())),
        HotkeyAttemptOutcome::ServiceUnavailable
    );
    // Platform's own "not available" text (race after is_available) is terminal.
    assert_eq!(
        hotkey_attempt_outcome(
            true,
            &Err("hotkey service is not available (thread failed to start)".to_owned())
        ),
        HotkeyAttemptOutcome::ServiceUnavailable
    );
    // Available service: success applies; taken/invalid/timeout stay retryable.
    assert_eq!(
        hotkey_attempt_outcome(true, &Ok(())),
        HotkeyAttemptOutcome::Applied
    );
    for retryable in [
        "RegisterHotKey failed: hotkey already registered",
        "another hotkey update is already in progress",
        "hotkey request timed out or was not processed",
        "invalid accelerator",
    ] {
        assert_eq!(
            hotkey_attempt_outcome(true, &Err(retryable.to_owned())),
            HotkeyAttemptOutcome::RetryWithBackoff,
            "transient failure must stay retryable: {retryable}"
        );
    }
    // F12 (bare/Shift+F12) and other syntactically invalid or reserved
    // accelerators are a deterministic failure: the platform's
    // "invalid hotkey accelerator ..." error must not enter the 5..60 s backoff
    // retry loop (audit F12). The platform parses before touching the current
    // registration, so an existing registration keeps working; runtime records
    // hotkey_ok=false + the error and does not retry until the setting changes.
    for invalid in [
        "invalid hotkey accelerator 'F12' (expected e.g. Ctrl+Alt+S; use an empty value to disable)",
        "invalid hotkey accelerator 'Shift+F12' (expected e.g. Ctrl+Alt+S; use an empty value to disable)",
        "invalid hotkey accelerator 'Ctrl+Alt+Del' (expected e.g. Ctrl+Alt+S; use an empty value to disable)",
    ] {
        assert_eq!(
            hotkey_attempt_outcome(true, &Err(invalid.to_owned())),
            HotkeyAttemptOutcome::InvalidAccelerator,
            "invalid/reserved accelerator must be terminal (no backoff retry): {invalid}"
        );
    }
}

#[test]
fn lock_screen_stays_locked_through_unknown_foreground() {
    use super::health::resolve_session_locked;
    // Some(LockApp) -> None (foreground unknown) -> Some(LockApp): an unknown
    // foreground sample must never be treated as "unlocked" (audit P3
    // lock-screen heuristic).
    let mut locked = false;
    locked = resolve_session_locked(locked, true, true);
    assert!(locked, "a LockApp foreground must latch session_locked");
    locked = resolve_session_locked(locked, false, false);
    assert!(
        locked,
        "an unknown foreground must keep the previous locked state"
    );
    locked = resolve_session_locked(locked, true, true);
    assert!(locked, "LockApp again keeps the session locked");
    // A resolved normal app is the real unlock signal.
    locked = resolve_session_locked(locked, true, false);
    assert!(!locked, "a known non-lock foreground clears session_locked");
}

#[test]
fn unknown_foreground_then_normal_app_is_unlocked() {
    use super::health::resolve_session_locked;
    // None -> Chrome while previously unlocked: the unknown sample keeps the
    // previous (unlocked) state and the resolved Chrome sample stays unlocked.
    let mut locked = false;
    locked = resolve_session_locked(locked, false, false);
    assert!(!locked, "unknown foreground must not invent a lock");
    locked = resolve_session_locked(locked, true, false);
    assert!(!locked);
    // Chrome -> None while unlocked also stays unlocked (no fake lock).
    locked = resolve_session_locked(locked, false, false);
    assert!(!locked);
}

#[test]
fn autostart_reconcile_policy_covers_toggle_and_concurrent_reset() {
    use super::settings::autostart_reconcile_needed;
    // Start-with-OS flipped in either direction -> reconcile.
    assert!(autostart_reconcile_needed(true, false, false, false));
    assert!(autostart_reconcile_needed(false, true, false, false));
    // No change -> no-op.
    assert!(!autostart_reconcile_needed(true, true, false, false));
    assert!(!autostart_reconcile_needed(false, false, false, false));
    // Write-locked settings are fallback defaults, never a user preference.
    assert!(!autostart_reconcile_needed(true, false, true, false));
    assert!(!autostart_reconcile_needed(false, true, true, false));
    // Custom --config-dir must never touch HKCU Run.
    assert!(!autostart_reconcile_needed(true, false, false, true));
    assert!(!autostart_reconcile_needed(false, true, false, true));
}

#[test]
fn claimed_second_instance_staleness_uses_claimed_mtime() {
    use super::ui_child::claimed_second_instance_is_stale;
    let now = SystemTime::now();
    // Missing mtime on the claimed copy: treat as fresh (never silently drop).
    assert!(!claimed_second_instance_is_stale(None, now));
    assert!(claimed_second_instance_is_stale(
        Some(now - Duration::from_secs(20)),
        now
    ));
    assert!(!claimed_second_instance_is_stale(
        Some(now - Duration::from_secs(2)),
        now
    ));
    // Future mtime (coarse clock skew) is never stale.
    assert!(!claimed_second_instance_is_stale(
        Some(now + Duration::from_secs(5)),
        now
    ));
}

#[test]
fn pending_ui_request_survives_child_exit_clear_and_reaches_new_child() {
    use super::ui_child::rewrite_pending_ui_request;
    use crate::shared::{UiLaunchOptions, UiRequest, UiRequestFile};
    use std::path::PathBuf;
    let dir: PathBuf = std::env::temp_dir().join(format!(
        "smoothscroll-pending-ui-request-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("ui-request.json");
    let options = UiLaunchOptions {
        tab: Some("apps".to_owned()),
        ..UiLaunchOptions::default()
    };
    assert!(
        UiRequestFile::from_request_with_options(&UiRequest::ShowSettings, &options).write(&path)
    );
    // The exited-child branch claims the pending request BEFORE
    // clear_runtime_snapshot removes `ui-request.json`; without the claim it
    // would be dropped (audit P3).
    let pending = UiRequestFile::claim(&path).expect("pending request claimed");
    assert!(!path.exists(), "claimed request is consumed from the path");
    // After the new child is spawned, the pending request is written back and
    // the new child claims it like any forwarded request.
    assert!(rewrite_pending_ui_request(&path, Some(pending)));
    let delivered = UiRequestFile::claim(&path).expect("new child claims pending request");
    assert_eq!(delivered.into_parts().1.tab.as_deref(), Some("apps"));
    assert!(!path.exists());
    // Nothing pending -> nothing written (no empty/stale file).
    assert!(!rewrite_pending_ui_request(&path, None));
    assert!(!path.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ui_only_preview_hotkey_status_uses_the_runtime_effective_rule() {
    use super::ui_child::preview_hotkey_status;
    // Preview `hotkey_ok` must match the live runtime: enable flag AND a
    // non-empty accelerator (empty accelerator = intentional disabled state).
    assert!(preview_hotkey_status(true, "Ctrl+Alt+S"));
    assert!(!preview_hotkey_status(true, ""));
    assert!(!preview_hotkey_status(true, "   "));
    assert!(!preview_hotkey_status(false, "Ctrl+Alt+S"));
    assert!(!preview_hotkey_status(false, ""));
}

#[test]
fn relative_config_dir_is_rejected_while_absolute_and_unc_are_kept() {
    // R-8: the help text promises an absolute path; a relative path depends on
    // the process cwd (a second launch from another cwd would resolve a
    // different config dir/instance key). Empty and drive-relative values keep
    // their own dedicated rejection messages.
    let mut args = Args::default();
    assert!(
        !relative_config_dir_requested(&args),
        "absent dir is default"
    );
    for owned in ["", "   ", "C:scratch", "C:"] {
        args.config_dir = Some(owned.into());
        assert!(
            !relative_config_dir_requested(&args),
            "{owned:?} must be handled by the empty/drive-relative checks, not this one"
        );
    }
    for relative in ["scratch", "./scratch", "..\\scratch", "scratch\\config"] {
        args.config_dir = Some(relative.into());
        assert!(
            relative_config_dir_requested(&args),
            "relative --config-dir {relative:?} must be rejected"
        );
    }
    #[cfg(windows)]
    {
        // Root-relative (no drive) is not absolute on Windows either.
        args.config_dir = Some("\\scratch".into());
        assert!(relative_config_dir_requested(&args));
        for absolute in [
            "C:\\scratch",
            "D:/scratch",
            "\\\\server\\share\\config",
            "\\\\?\\C:\\scratch",
        ] {
            args.config_dir = Some(absolute.into());
            assert!(
                !relative_config_dir_requested(&args),
                "absolute/UNC --config-dir {absolute:?} must stay allowed"
            );
        }
    }
}

#[test]
fn shutdown_wait_covers_bounded_cleanup_steps_and_request_deletion_is_marker_scoped() {
    // R-2: SHUTDOWN_WAIT_MAX must cover every bounded cleanup step (pacer stop,
    // tray stop, bounded pending-toggle save, graceful UI child close, log
    // flush) plus a margin; the hand-written 6 s missed slow-but-bounded
    // shutdowns and swallowed second launches.
    let bounded_steps = PACER_STOP_BOUND_MS
        + TRAY_STOP_BOUND_MS
        + CLEANUP_TOGGLE_SAVE_TIMEOUT_MS
        + UI_GRACEFUL_CLOSE_WAIT_MS
        + LOG_FLUSH_BOUND_MS;
    assert_eq!(
        SHUTDOWN_WAIT_MAX_MS,
        bounded_steps + SHUTDOWN_WAIT_MARGIN_MS
    );
    assert!(
        SHUTDOWN_WAIT_MAX_MS >= bounded_steps + SHUTDOWN_WAIT_MARGIN_MS,
        "the second-launch wait must cover all bounded cleanup steps"
    );
    assert!(
        SHUTDOWN_WAIT_MAX >= Duration::from_secs(11),
        "worst bounded shutdown is ~11 s with the graceful UI close; got {SHUTDOWN_WAIT_MAX:?}"
    );
    assert!(
        CLEANUP_TOGGLE_SAVE_TIMEOUT <= Duration::from_secs(1),
        "the shutdown toggle flush must use a short bounded lock wait, not the 5 s default"
    );
    assert!(
        UI_GRACEFUL_CLOSE_WAIT >= Duration::from_secs(3)
            && UI_GRACEFUL_CLOSE_WAIT <= Duration::from_secs(6),
        "graceful UI close wait must cover watchdog+close-save+flush but stay bounded"
    );

    // R-3: cleanup clears only second-launch requests proven to predate BOTH
    // the shutting-down marker and the runtime's last poll; a request at/after
    // either timestamp (or with unknown mtimes) belongs to a next-generation
    // launch and must be kept.
    let marker = SystemTime::now();
    let poll = marker + Duration::from_millis(10);
    assert!(cleanup_should_remove_second_instance_request(
        Some(marker - Duration::from_millis(50)),
        Some(marker),
        Some(poll)
    ));
    assert!(!cleanup_should_remove_second_instance_request(
        Some(marker + Duration::from_millis(50)),
        Some(marker),
        Some(poll)
    ));
    assert!(
        !cleanup_should_remove_second_instance_request(
            Some(marker - Duration::from_millis(5)),
            Some(marker),
            Some(marker - Duration::from_millis(10))
        ),
        "a request written after the last poll belongs to a next-generation launch"
    );
    assert!(
        !cleanup_should_remove_second_instance_request(Some(marker), Some(marker), Some(poll)),
        "equal mtimes are kept for coarse-timestamp filesystems"
    );
    assert!(!cleanup_should_remove_second_instance_request(
        Some(marker),
        None,
        Some(poll)
    ));
    assert!(!cleanup_should_remove_second_instance_request(
        None,
        Some(marker),
        Some(poll)
    ));
    assert!(!cleanup_should_remove_second_instance_request(
        Some(marker - Duration::from_millis(50)),
        Some(marker),
        None
    ));
}

#[test]
fn second_launch_handshake_withdraws_when_shutdown_or_mutex_released() {
    use super::{second_launch_handshake_step, HandshakeStep, SECOND_LAUNCH_ACK_MAX};
    let max = SECOND_LAUNCH_ACK_MAX;
    // Live runtime consumed our request: file gone, mutex held, no marker.
    assert_eq!(
        second_launch_handshake_step(false, false, true, Duration::ZERO, max),
        HandshakeStep::Consumed
    );
    // Request still pending on a live runtime: keep polling quickly; on
    // timeout leave it for the runtime.
    assert_eq!(
        second_launch_handshake_step(true, false, true, Duration::ZERO, max),
        HandshakeStep::KeepWaiting
    );
    assert_eq!(
        second_launch_handshake_step(true, false, true, max, max),
        HandshakeStep::TimedOut
    );
    // Shutdown marker appeared after our request (before or after it was
    // deleted by cleanup): withdraw/retry as the new runtime.
    assert_eq!(
        second_launch_handshake_step(true, true, true, Duration::ZERO, max),
        HandshakeStep::RetryAcquire
    );
    assert_eq!(
        second_launch_handshake_step(false, true, true, Duration::ZERO, max),
        HandshakeStep::RetryAcquire
    );
    // Mutex released while our request is still present: withdraw/retry.
    assert_eq!(
        second_launch_handshake_step(true, false, false, Duration::ZERO, max),
        HandshakeStep::RetryAcquire
    );
    // Mutex released after our request vanished without a marker (crash):
    // start our own runtime instead of believing it was consumed.
    assert_eq!(
        second_launch_handshake_step(false, false, false, Duration::ZERO, max),
        HandshakeStep::RetryAcquire
    );
}

#[test]
fn second_launch_withdraw_only_removes_own_request_nonce() {
    use super::withdraw_own_second_instance_request;
    use crate::shared::SecondInstanceRequest;
    let dir = std::env::temp_dir().join(format!(
        "smoothscroll-withdraw-request-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("second-instance.json");
    let ours = SecondInstanceRequest::from_options(false, &UiLaunchOptions::default());
    assert!(ours.write(&path));
    // A newer launch replaced the file with a different nonce: do not delete it.
    let mut newer = ours.clone();
    newer.reseed_nonce();
    assert!(newer.write(&path));
    assert!(!withdraw_own_second_instance_request(&path, ours.nonce));
    assert!(path.is_file());
    // Our own request is withdrawn by nonce match.
    assert!(withdraw_own_second_instance_request(&path, newer.nonce));
    assert!(!path.exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn resume_refresh_coalesces_and_unlock_event_dedupes_against_the_tick() {
    use super::health::{resume_refresh_needed, unlock_event_needs_refresh};
    // PS-6: SessionUnlocked refreshes when the lock is still marked active;
    // when the tick already cleared it and refreshed within the coalescing
    // window the event is merged into that refresh; when no refresh happened
    // recently (lock never detected) the event is the recovery signal.
    let coalesce = RESUME_REFRESH_COALESCE;
    assert!(unlock_event_needs_refresh(true, Duration::ZERO, coalesce));
    assert!(!unlock_event_needs_refresh(
        false,
        Duration::from_millis(100),
        coalesce
    ));
    assert!(!unlock_event_needs_refresh(
        false,
        coalesce - Duration::from_millis(1),
        coalesce
    ));
    assert!(unlock_event_needs_refresh(false, coalesce, coalesce));
    assert!(unlock_event_needs_refresh(
        false,
        Duration::from_secs(10),
        coalesce
    ));
    // SystemResume within the coalescing window of the last hook/pacer refresh
    // is merged into it; at/after the window it refreshes.
    assert!(!resume_refresh_needed(
        Duration::ZERO,
        RESUME_REFRESH_COALESCE
    ));
    assert!(!resume_refresh_needed(
        RESUME_REFRESH_COALESCE - Duration::from_millis(1),
        RESUME_REFRESH_COALESCE
    ));
    assert!(resume_refresh_needed(
        RESUME_REFRESH_COALESCE,
        RESUME_REFRESH_COALESCE
    ));
    assert!(resume_refresh_needed(
        Duration::from_secs(10),
        RESUME_REFRESH_COALESCE
    ));
    assert_eq!(RESUME_REFRESH_COALESCE, Duration::from_secs(2));
}

#[test]
fn display_change_restarts_pacer_only_on_refresh_or_topology_change() {
    use super::pacer::{
        display_change_needs_pacer_restart, display_topology_signature, DisplayRefreshState,
    };
    let monitor = |name: &str, x: i32, refresh_hz: u32, primary: bool| platform::MonitorInfo {
        device_name: name.to_owned(),
        friendly_name: name.to_owned(),
        x,
        y: 0,
        width_px: 1920,
        height_px: 1080,
        work_x: x,
        work_y: 0,
        work_width_px: 1920,
        work_height_px: 1040,
        is_primary: primary,
        refresh_hz,
        dpi: 96,
    };
    let two = [
        monitor("\\\\.\\DISPLAY1", 0, 60, true),
        monitor("\\\\.\\DISPLAY2", 1920, 144, false),
    ];
    let base = display_topology_signature(&two);
    // Order-independent: enumeration order must not change the signature.
    assert_eq!(
        base,
        display_topology_signature(&[two[1].clone(), two[0].clone()])
    );
    let moved = display_topology_signature(&[
        monitor("\\\\.\\DISPLAY1", 0, 60, true),
        monitor("\\\\.\\DISPLAY2", 2560, 144, false),
    ]);
    assert_ne!(base, moved, "geometry/monitor-placement change");
    let reordered = display_topology_signature(&[
        monitor("\\\\.\\DISPLAY1", 0, 60, false),
        monitor("\\\\.\\DISPLAY2", 1920, 144, true),
    ]);
    assert_ne!(base, reordered, "primary-monitor change");
    let refresh = display_topology_signature(&[
        monitor("\\\\.\\DISPLAY1", 0, 120, true),
        monitor("\\\\.\\DISPLAY2", 1920, 144, false),
    ]);
    assert_ne!(base, refresh, "per-monitor refresh change");
    let removed = display_topology_signature(&[two[0].clone()]);
    assert_ne!(base, removed, "monitor removed");

    let state = DisplayRefreshState {
        refresh_hz: 60,
        topology: base,
    };
    let same = state;
    assert!(
        display_change_needs_pacer_restart(None, &state, true),
        "first observation restarts once to re-read the mode"
    );
    assert!(
        !display_change_needs_pacer_restart(Some(&state), &same, true),
        "unchanged refresh rate and topology must keep the running pacer"
    );
    assert!(
        display_change_needs_pacer_restart(Some(&state), &same, false),
        "a pacer that is not running always restarts"
    );
    assert!(display_change_needs_pacer_restart(
        Some(&state),
        &DisplayRefreshState {
            refresh_hz: 120,
            topology: base,
        },
        true
    ));
    assert!(display_change_needs_pacer_restart(
        Some(&state),
        &DisplayRefreshState {
            refresh_hz: 60,
            topology: moved,
        },
        true
    ));
}

#[test]
fn panic_message_extracts_str_and_string_payloads() {
    let static_str: &'static str = "kaboom";
    assert_eq!(panic_message(&static_str), "kaboom");
    let owned = "owned message".to_owned();
    assert_eq!(panic_message(&owned), "owned message");
    assert_eq!(panic_message(&7u8), "unknown panic payload");
}
