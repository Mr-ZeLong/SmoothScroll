use super::*;
use crate::settings::{
    AppMonitorProfile, DeviceProfile, EasingMode, EngineTiming, MonitorProfile, MotionMode,
    Precision, RespectReduceMotion, ScrollProfile,
};

fn base_input<'a>() -> RouteInput<'a> {
    RouteInput {
        process_name: "chrome.exe",
        monitor_device_name: r"\\.\DISPLAY1",
        monitor_height_px: 1080.0,
        device_key: Some("vid_046d&pid_c52b"),
        modifiers: Modifiers::default(),
        axis: Axis::Vertical,
        source: InputSource::Wheel,
        delta: 120,
        target_elevated: false,
        target_windows_app: false,
        os_reduce_motion: false,
        own_window: false,
    }
}

fn settings_with_v3() -> AppSettings {
    let mut s = AppSettings::default();
    // The built-in default is Physics; these tests exercise the Pulse path.
    s.motion_options.physics = false;
    s.motion_options.adaptive = false;
    s.motion_options.precision = Precision::Unit;
    s.easing_mode = EasingMode::Pulse;
    s
}

/// Resolve through both implementations and assert they agree:
/// `resolve_route` (direct scans for small configs / cached index for large
/// ones) and `resolve_route_indexed` with a fresh [`RoutingIndex`]. Every
/// routing test therefore exercises both paths; the matrix test below adds
/// configs above the cache threshold plus unsanitized alias keys.
fn resolve_both(settings: &AppSettings, input: &RouteInput<'_>) -> RouteDecision {
    let direct = super::resolve_route(settings, input);
    let indexed =
        super::resolve_route_indexed(settings, &RoutingIndex::from_settings(settings), input);
    assert_eq!(
        direct, indexed,
        "direct vs indexed routing mismatch: process={:?} monitor={:?}",
        input.process_name, input.monitor_device_name
    );
    direct
}

#[test]
fn plain_wheel_captures_and_v3_activates_for_pulse() {
    let s = settings_with_v3();
    let d = resolve_both(&s, &base_input());
    assert!(d.capture);
    assert_eq!(d.axis, Axis::Vertical);
    assert_eq!(d.delta, 120.0);
    assert!(d.effective.v3_active());
    assert_eq!(d.effective.motion_mode, MotionMode::Pulse);
}

#[test]
fn built_in_default_feel_routes_as_physics_with_fine_output() {
    // The single default is Apple-style Physics + Fine: the V3 state machine
    // runs with q=1 and a 400 ms response.
    let s = AppSettings::default();
    let d = resolve_both(&s, &base_input());
    assert!(d.capture);
    assert_eq!(d.axis, Axis::Vertical);
    assert_eq!(d.delta, 120.0);
    assert!(d.effective.v3_active());
    assert_eq!(d.effective.motion_mode, MotionMode::Physics);
    assert_eq!(d.effective.engine_mode, EngineMode::Physics);
    assert_eq!(d.effective.easing_mode, EasingMode::QuinticOut);
    assert_eq!(d.effective.quantum, 1);
    assert_eq!(d.effective.step_size_px, 120.0);
    assert_eq!(d.effective.animation_time_ms, 400.0);
    assert_eq!(d.effective.max_velocity, 20.0);
    assert_eq!(d.effective.acceleration_max, 2.5);
    // Horizontal smoothing is on by default too.
    let mut horizontal = base_input();
    horizontal.axis = Axis::Horizontal;
    assert!(resolve_both(&s, &horizontal).capture);
}

#[test]
fn wechat_uses_the_builtin_physics_default() {
    // The v3 native pass-through was reverted (it did not fix the 公众号
    // list and felt worse than Physics elsewhere); WeChat is back on the
    // built-in Physics feel like every other app.
    let s = AppSettings::default();
    let mut input = base_input();
    input.process_name = "weixin.exe";
    let d = resolve_both(&s, &input);
    assert!(d.capture);
    assert_eq!(d.pass, None);
    assert!(d.effective.v3_active());
    assert_eq!(d.effective.motion_mode, MotionMode::Physics);
    assert_eq!(d.effective.quantum, 1);
    assert_eq!(d.effective.animation_time_ms, 400.0);
    assert_eq!(d.effective.acceleration_max, 2.5);

    // A user can still opt WeChat out explicitly in Apps.
    let mut s = AppSettings::default();
    s.set_app_profile("weixin", PROFILE_DISABLED);
    let d = resolve_both(&s, &input);
    assert!(!d.capture);
    assert_eq!(d.pass, Some(PassReason::AppProfileDisabled));
}

#[test]
fn kill_switch_and_game_mode_pass_through() {
    let mut s = settings_with_v3();
    s.enabled = false;
    let d = resolve_both(&s, &base_input());
    assert!(!d.capture);
    assert_eq!(d.pass, Some(PassReason::Disabled));

    let mut s = settings_with_v3();
    s.game_mode_known_apps = vec!["CHROME.EXE".into()];
    let d = resolve_both(&s, &base_input());
    assert!(!d.capture);
    assert_eq!(d.pass, Some(PassReason::GameMode));

    s.game_mode_enabled = false;
    assert!(resolve_both(&s, &base_input()).capture);
}

#[test]
fn windows_native_apps_auto_disable_unless_forced() {
    let s = settings_with_v3();
    let mut input = base_input();
    input.target_windows_app = true;
    let d = resolve_both(&s, &input);
    assert!(!d.capture);
    assert_eq!(d.pass, Some(PassReason::WindowsNativeApp));

    let mut forced = s.clone();
    forced.force_enable_all_apps = true;
    assert!(resolve_both(&forced, &input).capture);
}

#[test]
fn reverse_and_horizontal_invert_math() {
    let mut s = settings_with_v3();
    s.reverse_wheel_direction = true;
    let d = resolve_both(&s, &base_input());
    assert_eq!(d.delta, -120.0);

    let mut s = settings_with_v3();
    s.horizontal_invert = true;
    s.horizontal_smoothness = true;
    let mut input = base_input();
    input.axis = Axis::Horizontal;
    let d = resolve_both(&s, &input);
    assert!(d.capture);
    assert_eq!(d.delta, -120.0);
}

#[test]
fn physical_horizontal_reverse_and_horizontal_invert_compose() {
    let mut input = base_input();
    input.axis = Axis::Horizontal;

    // Default (reverse=false, horizontal_invert=false) is unchanged.
    let s = settings_with_v3();
    let d = resolve_both(&s, &input);
    assert!(d.capture);
    assert_eq!(d.axis, Axis::Horizontal);
    assert_eq!(d.delta, 120.0);
    assert!(!d.effective.reverse_wheel_direction);

    // Global reverse flips physical horizontal input.
    let mut s = settings_with_v3();
    s.reverse_wheel_direction = true;
    let d = resolve_both(&s, &input);
    assert!(d.capture);
    assert_eq!(d.delta, -120.0);

    // horizontal_invert alone flips it too.
    let mut s = settings_with_v3();
    s.horizontal_invert = true;
    let d = resolve_both(&s, &input);
    assert!(d.capture);
    assert_eq!(d.delta, -120.0);

    // reverse + horizontal_invert compose (double flip -> original sign).
    let mut s = settings_with_v3();
    s.reverse_wheel_direction = true;
    s.horizontal_invert = true;
    let d = resolve_both(&s, &input);
    assert!(d.capture);
    assert_eq!(d.delta, 120.0);
    assert!(d.effective.reverse_wheel_direction);
}

#[test]
fn shift_conversion_flips_vertical_to_horizontal() {
    let mut s = settings_with_v3();
    s.shift_wheel_behavior = ShiftWheelBehavior::ConvertToHorizontal;
    let mut input = base_input();
    input.modifiers.shift = true;
    let d = resolve_both(&s, &input);
    assert!(d.capture);
    assert_eq!(d.axis, Axis::Horizontal);
    assert_eq!(d.delta, -120.0);
    assert!(d.flags.shift_converted);

    s.reverse_wheel_direction = true;
    let d = resolve_both(&s, &input);
    assert_eq!(d.delta, 120.0);

    s.horizontal_invert = true;
    let d = resolve_both(&s, &input);
    assert_eq!(d.delta, -120.0);
}

#[test]
fn shift_preserve_keeps_vertical_smooth() {
    let s = settings_with_v3();
    let mut input = base_input();
    input.modifiers.shift = true;
    let d = resolve_both(&s, &input);
    assert!(d.capture);
    assert_eq!(d.axis, Axis::Vertical);
    assert_eq!(d.delta, 120.0);
}

#[test]
fn ctrl_zoom_requires_smooth_zoom_and_no_passthrough() {
    let mut s = settings_with_v3();
    let mut input = base_input();
    input.modifiers.ctrl = true;
    let d = resolve_both(&s, &input);
    assert!(!d.capture);
    assert_eq!(d.pass, Some(PassReason::ZoomDisabled));

    s.smooth_zoom = true;
    let d = resolve_both(&s, &input);
    assert!(d.capture);
    assert!(d.flags.zoom);
    assert_eq!(d.delta, 120.0);

    s.zoom_invert = true;
    s.zoom_sensitivity = 2.0;
    let d = resolve_both(&s, &input);
    assert_eq!(d.delta, -120.0);
    assert_eq!(d.effective.speed_scale, 2.0);

    s.modifier_passthrough.ctrl = true;
    let d = resolve_both(&s, &input);
    assert!(!d.capture);
    assert_eq!(d.pass, Some(PassReason::CtrlPassthrough));

    // Ctrl+Shift is never treated as isolated zoom.
    s.modifier_passthrough.ctrl = false;
    input.modifiers.shift = true;
    let d = resolve_both(&s, &input);
    assert!(!d.capture);
}

#[test]
fn win_modifier_is_not_stolen_by_zoom_or_quick_scroll() {
    // Ctrl+Win+wheel: Win is not a routing modifier, so the chord must pass
    // through instead of zooming (or triggering quick scroll when Ctrl is the
    // quick modifier).
    let mut s = settings_with_v3();
    s.smooth_zoom = true;
    let mut input = base_input();
    input.modifiers.ctrl = true;
    input.modifiers.win = true;
    let d = resolve_both(&s, &input);
    assert!(!d.capture);
    assert_eq!(d.pass, Some(PassReason::CtrlPassthrough));

    let mut s = settings_with_v3();
    s.smooth_zoom = true;
    s.quick_scroll_modifier = QuickScrollModifier::Ctrl;
    let d = resolve_both(&s, &input);
    assert!(!d.capture);
    assert_eq!(d.pass, Some(PassReason::CtrlPassthrough));

    // Win alone is ignored for plain smoothing (the Windows key is not a
    // routing modifier in the platform layer either).
    let mut s = settings_with_v3();
    s.quick_scroll_modifier = QuickScrollModifier::Ctrl;
    let mut win_only = base_input();
    win_only.modifiers.win = true;
    let d = resolve_both(&s, &win_only);
    assert!(d.capture);
    assert!(!d.flags.quick_scroll);
    assert!(!d.flags.zoom);
}

#[test]
fn alt_is_precision_unless_passthrough_or_quick_modifier() {
    let mut s = settings_with_v3();
    let mut input = base_input();
    input.modifiers.alt = true;
    let d = resolve_both(&s, &input);
    assert!(d.capture);
    assert!(d.flags.precise_scroll);
    assert!((d.effective.speed_scale - 0.35).abs() < 1e-9);

    s.modifier_passthrough.alt = true;
    let d = resolve_both(&s, &input);
    assert!(!d.capture);
    assert_eq!(d.pass, Some(PassReason::AltPassthrough));

    s.modifier_passthrough.alt = false;
    s.quick_scroll_modifier = QuickScrollModifier::Alt;
    s.quick_scroll_multiplier = 2.5;
    let d = resolve_both(&s, &input);
    assert!(d.capture);
    assert!(d.flags.quick_scroll);
    assert!(!d.flags.precise_scroll);
    assert!((d.effective.speed_scale - 2.5).abs() < 1e-9);
}

#[test]
fn horizontal_wheel_requires_horizontal_smoothness() {
    let mut s = settings_with_v3();
    // The built-in default enables horizontal smoothing; exercise the
    // opt-out path explicitly.
    s.horizontal_smoothness = false;
    let mut input = base_input();
    input.axis = Axis::Horizontal;
    let d = resolve_both(&s, &input);
    assert!(!d.capture);
    assert_eq!(d.pass, Some(PassReason::HorizontalSmoothingOff));

    // Reverse direction does not bypass the horizontal-smoothing gate.
    s.reverse_wheel_direction = true;
    let d = resolve_both(&s, &input);
    assert!(!d.capture);
    assert_eq!(d.pass, Some(PassReason::HorizontalSmoothingOff));

    s.horizontal_smoothness = true;
    let d = resolve_both(&s, &input);
    assert!(d.capture);
}

#[test]
fn touchpad_requires_toggle_and_applies_pixel_multiplier() {
    let mut s = settings_with_v3();
    let mut input = base_input();
    input.source = InputSource::Touchpad;
    input.delta = 24;
    let d = resolve_both(&s, &input);
    assert!(!d.capture);
    assert_eq!(d.pass, Some(PassReason::TouchpadSmoothingOff));

    s.touchpad_smoothing_enabled = true;
    s.touchpad_pixel_multiplier = 1.5;
    let d = resolve_both(&s, &input);
    assert!(d.capture);
    assert_eq!(d.delta, 36.0);
    assert!(d.flags.touchpad);
}

#[test]
fn profile_precedence_and_disabled() {
    let mut s = settings_with_v3();
    let mut p_app = ScrollProfile::default();
    p_app.id = "p_app".into();
    p_app.name = "App".into();
    p_app.step_size_px = 200.0;
    let mut p_mon = ScrollProfile::default();
    p_mon.id = "p_mon".into();
    p_mon.name = "Mon".into();
    p_mon.step_size_px = 300.0;
    let mut p_appmon = ScrollProfile::default();
    p_appmon.id = "p_appmon".into();
    p_appmon.name = "AppMon".into();
    p_appmon.step_size_px = 400.0;
    s.profiles = vec![p_app, p_mon, p_appmon];
    s.monitor_profiles.push(crate::settings::MonitorProfile {
        device_name: r"\\.\DISPLAY1".into(),
        friendly_name: "Primary".into(),
        profile_id: "p_mon".into(),

        ..Default::default()
    });
    s.set_app_profile("chrome.exe", "p_app");

    let d = resolve_both(&s, &base_input());
    assert_eq!(d.effective.step_size_px, 200.0);

    set_app_monitor_profile(&mut s, "chrome.exe", r"\\.\DISPLAY1", "Primary", "p_appmon");
    let d = resolve_both(&s, &base_input());
    assert_eq!(d.effective.step_size_px, 400.0);

    // App disabled wins over monitor profile.
    s.set_app_profile("chrome.exe", PROFILE_DISABLED);
    s.app_monitor_profiles.clear();
    let d = resolve_both(&s, &base_input());
    assert!(!d.capture);
    assert_eq!(d.pass, Some(PassReason::AppProfileDisabled));

    // A monitor profile still applies to a different process.
    let mut input = base_input();
    input.process_name = "notepad.exe";
    input.target_windows_app = false;
    let d = resolve_both(&s, &input);
    assert_eq!(d.effective.step_size_px, 300.0);
}

#[test]
fn device_profile_overlays_and_bypass() {
    let mut s = settings_with_v3();
    s.device_profiles.push(DeviceProfile {
        device_key: "vid_046d&pid_c52b".into(),
        name: "MX Master".into(),
        enabled: None,
        step_size_px: Some(250.0),
        speed_multiplier: Some(1.5),
        reverse_wheel_direction: Some(true),
        ..DeviceProfile::default()
    });
    let d = resolve_both(&s, &base_input());
    assert!(d.capture);
    assert_eq!(d.effective.step_size_px, 250.0);
    assert_eq!(d.effective.speed_scale, 1.5);
    assert_eq!(d.delta, -120.0);

    s.device_profiles[0].enabled = Some(false);
    let d = resolve_both(&s, &base_input());
    assert!(!d.capture);
    assert_eq!(d.pass, Some(PassReason::DeviceBypass));

    s.device_profiles[0].enabled = Some(true);
    s.enabled = false;
    let d = resolve_both(&s, &base_input());
    assert!(d.capture, "force-enabled device overrides global switch");
}

#[test]
fn safety_mode_and_legacy_timing_fall_back_to_legacy_quintic() {
    let mut s = settings_with_v3();
    s.suspend_v3_motion = true;
    let d = resolve_both(&s, &base_input());
    assert!(d.capture);
    assert!(!d.effective.v3_active());
    assert_eq!(d.effective.motion_mode, MotionMode::Legacy);
    assert_eq!(d.effective.easing_mode, EasingMode::QuinticOut);

    let mut s = settings_with_v3();
    s.engine_timing = EngineTiming::Legacy;
    s.motion_options.physics = true;
    let d = resolve_both(&s, &base_input());
    assert!(!d.effective.v3_active());
    assert_eq!(d.effective.motion_mode, MotionMode::Legacy);

    // Physics profile stays V3 when timing is Windows and safety off.
    let mut s = settings_with_v3();
    let mut p = ScrollProfile::default();
    p.id = "p".into();
    p.name = "Physics".into();
    p.motion_options.physics = true;
    p.easing_mode = EasingMode::Pulse;
    s.profiles.push(p);
    s.set_app_profile("chrome.exe", "p");
    let d = resolve_both(&s, &base_input());
    assert!(d.effective.v3_active());
    assert_eq!(d.effective.motion_mode, MotionMode::Physics);
}

#[test]
fn reduce_motion_and_animation_toggle_make_instant() {
    let mut s = settings_with_v3();
    let mut input = base_input();
    input.os_reduce_motion = true;
    let d = resolve_both(&s, &input);
    assert!(d.capture);
    assert!(d.effective.instant);
    assert!(!d.effective.v3_active());
    assert!(!d.flags.reduced_motion || d.effective.instant);

    s.respect_reduce_motion = RespectReduceMotion::Never;
    let d = resolve_both(&s, &input);
    assert!(!d.effective.instant);
    assert!(d.effective.v3_active());

    s.animation_time_enabled = false;
    let d = resolve_both(&s, &input);
    assert!(d.effective.instant);
    assert!(!d.effective.v3_active());
}

#[test]
fn raw_output_mode_passes_unless_conversion_active() {
    let mut s = settings_with_v3();
    s.wheel_output_mode = WheelOutputMode::Raw;
    let d = resolve_both(&s, &base_input());
    assert!(!d.capture);
    assert_eq!(d.pass, Some(PassReason::RawOutputMode));

    s.vertical_to_horizontal_apps = vec!["chrome.exe".into()];
    let d = resolve_both(&s, &base_input());
    assert!(d.capture);
    assert_eq!(d.axis, Axis::Horizontal);
    assert_eq!(d.delta, -120.0);

    // Physical horizontal input is not a vertical-to-horizontal conversion:
    // Raw still passes it through and the conversion flag stays false.
    let mut horiz = base_input();
    horiz.axis = Axis::Horizontal;
    let d = resolve_both(&s, &horiz);
    assert!(!d.capture);
    assert_eq!(d.pass, Some(PassReason::RawOutputMode));
    assert!(!d.flags.vertical_to_horizontal);

    // With smoothing enabled it is captured as ordinary horizontal input
    // (not sign-flipped by the vertical conversion rule).
    let mut smooth = settings_with_v3();
    smooth.vertical_to_horizontal_apps = vec!["chrome.exe".into()];
    let d = resolve_both(&smooth, &horiz);
    assert!(d.capture);
    assert_eq!(d.axis, Axis::Horizontal);
    assert_eq!(d.delta, 120.0);
    assert!(!d.flags.vertical_to_horizontal);
}

#[test]
fn discrete_wheel_app_gets_whole_notch_output() {
    let mut s = settings_with_v3();
    s.discrete_wheel_apps = vec!["reaper.exe".into()];
    let mut input = base_input();
    input.process_name = "reaper.exe";
    let d = resolve_both(&s, &input);
    assert!(d.capture);
    assert!(d.flags.discrete_wheel);
    assert_eq!(
        d.effective.wheel_output_mode,
        WheelOutputMode::PreserveWholeNotches
    );
}

#[test]
fn elevated_and_own_window_always_pass() {
    let s = settings_with_v3();
    let mut input = base_input();
    input.target_elevated = true;
    let d = resolve_both(&s, &input);
    assert!(!d.capture);
    assert_eq!(d.pass, Some(PassReason::TargetElevated));

    let mut input = base_input();
    input.own_window = true;
    let d = resolve_both(&s, &input);
    assert!(!d.capture);
    assert_eq!(d.pass, Some(PassReason::OwnWindow));
}

#[test]
fn screen_span_scale_and_span_bounds() {
    let mut s = settings_with_v3();
    s.screen_span_scale = true;
    let mut input = base_input();
    input.monitor_height_px = 2160.0;
    let d = resolve_both(&s, &input);
    assert!((d.effective.screen_span_factor - 1.35).abs() < 1e-9);
    assert_eq!(d.effective.speed_scale, 1.0);
    input.monitor_height_px = 4000.0;
    let d = resolve_both(&s, &input);
    assert!((d.effective.screen_span_factor - 1.35).abs() < 1e-9);
    input.monitor_height_px = 500.0;
    let d = resolve_both(&s, &input);
    assert!((d.effective.screen_span_factor - 0.85).abs() < 1e-9);
    // 1200/1080 = 1.111... stays inside the clamp and is applied linearly.
    input.monitor_height_px = 1200.0;
    let d = resolve_both(&s, &input);
    assert!((d.effective.screen_span_factor - (1200.0 / 1080.0)).abs() < 1e-9);
}

#[test]
fn profile_reverse_and_horizontal_smoothness_overlay() {
    let mut s = settings_with_v3();
    // Opposite global values prove the profile fields are overlaid.
    assert!(!s.reverse_wheel_direction);
    assert!(s.horizontal_smoothness);
    let mut p = ScrollProfile::default();
    p.id = "p_rev".into();
    p.name = "Reverse".into();
    p.reverse_wheel_direction = true;
    p.horizontal_smoothness = false;
    s.profiles.push(p);
    s.set_app_profile("chrome.exe", "p_rev");

    // Vertical notch: profile reverse flips the output sign.
    let d = resolve_both(&s, &base_input());
    assert!(d.capture);
    assert_eq!(d.axis, Axis::Vertical);
    assert_eq!(d.delta, -120.0);
    assert!(d.effective.reverse_wheel_direction);
    assert!(!d.effective.horizontal_smoothness);

    // Physical horizontal wheel: profile horizontal_smoothness=false acts
    // like the global switch and passes the event through raw.
    let mut horizontal = base_input();
    horizontal.axis = Axis::Horizontal;
    let d = resolve_both(&s, &horizontal);
    assert!(!d.capture);
    assert_eq!(d.pass, Some(PassReason::HorizontalSmoothingOff));

    // A profile can also turn horizontal smoothing on when global is off.
    let mut on = settings_with_v3();
    on.horizontal_smoothness = false;
    let mut p_on = ScrollProfile::default();
    p_on.id = "p_on".into();
    p_on.name = "On".into();
    p_on.horizontal_smoothness = true;
    on.profiles.push(p_on);
    on.set_app_profile("chrome.exe", "p_on");
    let d = resolve_both(&on, &horizontal);
    assert!(d.capture);
    assert!(d.effective.horizontal_smoothness);

    // Profile reverse also applies to profile-driven Shift conversion
    // (like the global reverse switch does for global conversion).
    let mut shift_settings = settings_with_v3();
    let mut p_shift = ScrollProfile::default();
    p_shift.id = "p_shift".into();
    p_shift.name = "Shift".into();
    p_shift.reverse_wheel_direction = true;
    p_shift.horizontal_smoothness = true;
    p_shift.shift_wheel_behavior = ShiftWheelBehavior::ConvertToHorizontal;
    shift_settings.profiles.push(p_shift);
    shift_settings.set_app_profile("chrome.exe", "p_shift");
    let mut shift = base_input();
    shift.modifiers.shift = true;
    let d = resolve_both(&shift_settings, &shift);
    assert!(d.capture);
    assert_eq!(d.axis, Axis::Horizontal);
    assert!(d.flags.shift_converted);
    assert_eq!(d.delta, 120.0);

    // Profile reverse also flips physical horizontal input, and composes
    // with the global horizontal invert.
    let d = resolve_both(&shift_settings, &horizontal);
    assert!(d.capture);
    assert_eq!(d.axis, Axis::Horizontal);
    assert_eq!(d.delta, -120.0);
    assert!(d.effective.reverse_wheel_direction);
    let mut invert_settings = shift_settings.clone();
    invert_settings.horizontal_invert = true;
    let d = resolve_both(&invert_settings, &horizontal);
    assert!(d.capture);
    assert_eq!(d.delta, 120.0);
}

#[test]
fn device_overrides_profile_for_reverse_and_horizontal_smoothness() {
    let mut s = settings_with_v3();
    let mut p = ScrollProfile::default();
    p.id = "p_rev".into();
    p.name = "Reverse".into();
    p.reverse_wheel_direction = true;
    p.horizontal_smoothness = false;
    s.profiles.push(p);
    s.set_app_profile("chrome.exe", "p_rev");
    s.device_profiles.push(DeviceProfile {
        device_key: "vid_046d&pid_c52b".into(),
        name: "MX Master".into(),
        enabled: None,
        reverse_wheel_direction: Some(false),
        horizontal_smoothness: Some(true),
        ..DeviceProfile::default()
    });

    // Device profile (highest precedence) overrides the app profile.
    let d = resolve_both(&s, &base_input());
    assert_eq!(d.delta, 120.0);
    assert!(!d.effective.reverse_wheel_direction);
    let mut horizontal = base_input();
    horizontal.axis = Axis::Horizontal;
    let d = resolve_both(&s, &horizontal);
    assert!(d.capture);
    assert!(d.effective.horizontal_smoothness);
    // Device reverse=false overrides the profile reverse=true on physical
    // horizontal input (device also forces horizontal smoothing on).
    assert_eq!(d.delta, 120.0);

    // A device reverse=true overrides a profile reverse=false.
    let mut device_rev = settings_with_v3();
    device_rev.device_profiles.push(DeviceProfile {
        device_key: "vid_046d&pid_c52b".into(),
        name: "MX Master".into(),
        enabled: None,
        reverse_wheel_direction: Some(true),
        horizontal_smoothness: Some(true),
        ..DeviceProfile::default()
    });
    let d = resolve_both(&device_rev, &horizontal);
    assert!(d.capture);
    assert_eq!(d.delta, -120.0);

    // Without a matching device, the profile overrides the global switch.
    let mut unknown_device = base_input();
    unknown_device.device_key = None;
    let d = resolve_both(&s, &unknown_device);
    assert_eq!(d.delta, -120.0);
    assert!(d.effective.reverse_wheel_direction);
    let mut horizontal_global = base_input();
    horizontal_global.device_key = None;
    horizontal_global.axis = Axis::Horizontal;
    let d = resolve_both(&s, &horizontal_global);
    assert!(!d.capture);
    assert_eq!(d.pass, Some(PassReason::HorizontalSmoothingOff));
}

#[test]
fn quick_scroll_modifier_options_resolve_before_zoom_and_passthrough() {
    // quick = None: Ctrl/Alt keep their zoom / precision / passthrough
    // behaviour.
    let mut s = settings_with_v3();
    s.smooth_zoom = true;
    s.zoom_sensitivity = 2.0;
    let mut ctrl = base_input();
    ctrl.modifiers.ctrl = true;
    let d = resolve_both(&s, &ctrl);
    assert!(d.capture);
    assert!(d.flags.zoom);
    assert!(!d.flags.quick_scroll);
    assert!((d.effective.speed_scale - 2.0).abs() < 1e-9);

    s.modifier_passthrough.ctrl = true;
    let d = resolve_both(&s, &ctrl);
    assert!(!d.capture);
    assert_eq!(d.pass, Some(PassReason::CtrlPassthrough));

    let mut alt = base_input();
    alt.modifiers.alt = true;
    s.modifier_passthrough.alt = true;
    let d = resolve_both(&s, &alt);
    assert!(!d.capture);
    assert_eq!(d.pass, Some(PassReason::AltPassthrough));
    s.modifier_passthrough.alt = false;
    let d = resolve_both(&s, &alt);
    assert!(d.capture);
    assert!(d.flags.precise_scroll);
    assert!(!d.flags.quick_scroll);

    // quick = Ctrl: Ctrl+Wheel applies the quick multiplier instead of
    // zoom or Ctrl passthrough.
    let mut s = settings_with_v3();
    s.quick_scroll_modifier = QuickScrollModifier::Ctrl;
    s.quick_scroll_multiplier = 3.0;
    s.smooth_zoom = true;
    s.zoom_sensitivity = 2.0;
    s.modifier_passthrough.ctrl = true;
    let d = resolve_both(&s, &ctrl);
    assert!(d.capture);
    assert!(d.flags.quick_scroll);
    assert!(!d.flags.zoom);
    assert!(!d.flags.precise_scroll);
    assert_eq!(d.axis, Axis::Vertical);
    assert_eq!(d.delta, 120.0);
    assert!((d.effective.speed_scale - 3.0).abs() < 1e-9);
    // Ctrl+Alt is not the Ctrl quick chord; it remains Ctrl passthrough.
    let mut ctrl_alt = ctrl.clone();
    ctrl_alt.modifiers.alt = true;
    let d = resolve_both(&s, &ctrl_alt);
    assert!(!d.capture);
    assert_eq!(d.pass, Some(PassReason::CtrlPassthrough));

    // quick = Alt: Alt+Wheel applies quick even when Alt passthrough is on.
    let mut s = settings_with_v3();
    s.quick_scroll_modifier = QuickScrollModifier::Alt;
    s.quick_scroll_multiplier = 4.0;
    s.modifier_passthrough.alt = true;
    let d = resolve_both(&s, &alt);
    assert!(d.capture);
    assert!(d.flags.quick_scroll);
    assert!(!d.flags.precise_scroll);
    assert!((d.effective.speed_scale - 4.0).abs() < 1e-9);

    // quick = Shift: Shift+Wheel applies quick and keeps the axis logic.
    let mut s = settings_with_v3();
    s.quick_scroll_modifier = QuickScrollModifier::Shift;
    s.quick_scroll_multiplier = 5.0;
    let mut shift = base_input();
    shift.modifiers.shift = true;
    let d = resolve_both(&s, &shift);
    assert!(d.capture);
    assert!(d.flags.quick_scroll);
    assert!(!d.flags.precise_scroll);
    assert_eq!(d.axis, Axis::Vertical);
    assert!((d.effective.speed_scale - 5.0).abs() < 1e-9);
    // Shift quick scroll is a plain vertical gesture: ConvertToHorizontal (and
    // vertical-to-horizontal conversion) must not compose with it.
    s.shift_wheel_behavior = ShiftWheelBehavior::ConvertToHorizontal;
    let d = resolve_both(&s, &shift);
    assert!(d.capture);
    assert!(d.flags.quick_scroll);
    assert!(!d.flags.shift_converted);
    assert!(!d.flags.vertical_to_horizontal);
    assert_eq!(d.axis, Axis::Vertical);
    assert_eq!(d.delta, 120.0);
    assert!((d.effective.speed_scale - 5.0).abs() < 1e-9);

    // quick = Ctrl+Alt: applies on Ctrl+Alt even with both passthroughs on
    // and smooth zoom enabled.
    let mut s = settings_with_v3();
    s.quick_scroll_modifier = QuickScrollModifier::CtrlAlt;
    s.quick_scroll_multiplier = 6.0;
    s.smooth_zoom = true;
    s.modifier_passthrough.ctrl = true;
    s.modifier_passthrough.alt = true;
    let d = resolve_both(&s, &ctrl_alt);
    assert!(d.capture);
    assert!(d.flags.quick_scroll);
    assert!(!d.flags.zoom);
    assert!(!d.flags.precise_scroll);
    assert_eq!(d.delta, 120.0);
    assert!((d.effective.speed_scale - 6.0).abs() < 1e-9);
    // Ctrl alone is not the Ctrl+Alt chord: passthrough still applies.
    let d = resolve_both(&s, &ctrl);
    assert!(!d.capture);
    assert_eq!(d.pass, Some(PassReason::CtrlPassthrough));
}

#[test]
fn unknown_app_monitor_profile_falls_through_precedence() {
    fn profile(id: &str, step: f64) -> ScrollProfile {
        let mut p = ScrollProfile::default();
        p.id = id.into();
        p.name = id.into();
        p.step_size_px = step;
        p
    }
    let mut s = settings_with_v3();
    s.profiles = vec![
        profile("p_app", 200.0),
        profile("p_mon", 300.0),
        profile("p_appmon", 400.0),
    ];
    s.monitor_profiles.push(MonitorProfile {
        device_name: r"\\.\DISPLAY1".into(),
        friendly_name: "Primary".into(),
        profile_id: "p_mon".into(),

        ..Default::default()
    });
    s.set_app_profile("chrome.exe", "p_app");
    // App+monitor binding points at a deleted profile: fall through to the
    // valid app binding instead of jumping to Global.
    s.app_monitor_profiles.push(AppMonitorProfile {
        process_name: "chrome".into(),
        device_name: r"\\.\DISPLAY1".into(),
        friendly_name: "Primary".into(),
        profile_id: "deleted".into(),

        ..Default::default()
    });
    let d = resolve_both(&s, &base_input());
    assert!(d.capture);
    assert_eq!(d.effective.step_size_px, 200.0);

    // No app binding: fall through to the valid monitor binding.
    s.remove_app_profile("chrome.exe");
    let d = resolve_both(&s, &base_input());
    assert_eq!(d.effective.step_size_px, 300.0);

    // Monitor binding also points at a deleted profile: Global.
    s.monitor_profiles[0].profile_id = "deleted".into();
    let d = resolve_both(&s, &base_input());
    assert!(d.capture);
    assert_eq!(d.effective.step_size_px, 120.0);

    // A valid app+monitor binding still outranks the app-level binding.
    s.monitor_profiles[0].profile_id = "p_mon".into();
    s.app_monitor_profiles[0].profile_id = "p_appmon".into();
    s.set_app_profile("chrome.exe", "p_app");
    let d = resolve_both(&s, &base_input());
    assert_eq!(d.effective.step_size_px, 400.0);
}

#[test]
fn monitor_only_disabled_binding_passes_through() {
    let mut s = settings_with_v3();
    s.monitor_profiles.push(MonitorProfile {
        device_name: r"\\.\DISPLAY1".into(),
        friendly_name: "Primary".into(),
        profile_id: PROFILE_DISABLED.into(),

        ..Default::default()
    });
    let d = resolve_both(&s, &base_input());
    assert!(!d.capture);
    assert_eq!(d.pass, Some(PassReason::ProfileDisabled));
    assert_eq!(
        profile_label(&s, "chrome.exe", r"\\.\DISPLAY1"),
        "Disabled (pass-through)"
    );

    // A monitor binding on a different monitor does not disable DISPLAY1.
    let mut other = base_input();
    other.monitor_device_name = r"\\.\DISPLAY2";
    assert!(resolve_both(&s, &other).capture);

    // A valid app binding outranks the monitor-only disabled binding.
    let mut p = ScrollProfile::default();
    p.id = "p_app".into();
    p.name = "App".into();
    p.step_size_px = 200.0;
    p.horizontal_smoothness = true;
    s.profiles.push(p);
    s.set_app_profile("chrome.exe", "p_app");
    let d = resolve_both(&s, &base_input());
    assert!(d.capture);
    assert_eq!(d.effective.step_size_px, 200.0);

    // Device force-enabled overrides the disabled monitor binding.
    s.remove_app_profile("chrome.exe");
    s.device_profiles.push(DeviceProfile {
        device_key: "vid_046d&pid_c52b".into(),
        name: "Mouse".into(),
        enabled: Some(true),
        ..DeviceProfile::default()
    });
    let d = resolve_both(&s, &base_input());
    assert!(d.capture);
    assert_eq!(d.effective.step_size_px, 120.0);
}

#[test]
fn app_monitor_disabled_binding_outranks_app_profile() {
    let mut s = settings_with_v3();
    let mut p_app = ScrollProfile::default();
    p_app.id = "p_app".into();
    p_app.name = "App".into();
    p_app.step_size_px = 200.0;
    p_app.horizontal_smoothness = true;
    s.profiles.push(p_app);
    s.set_app_profile("chrome.exe", "p_app");
    s.app_monitor_profiles.push(AppMonitorProfile {
        process_name: "chrome".into(),
        device_name: r"\\.\DISPLAY1".into(),
        friendly_name: "Primary".into(),
        profile_id: PROFILE_DISABLED.into(),

        ..Default::default()
    });
    let d = resolve_both(&s, &base_input());
    assert!(!d.capture);
    assert_eq!(d.pass, Some(PassReason::AppProfileDisabled));
    assert_eq!(
        profile_label(&s, "chrome.exe", r"\\.\DISPLAY1"),
        "Disabled (pass-through)"
    );

    // Device force-enabled overrides the disabled app+monitor binding.
    s.device_profiles.push(DeviceProfile {
        device_key: "vid_046d&pid_c52b".into(),
        name: "Mouse".into(),
        enabled: Some(true),
        ..DeviceProfile::default()
    });
    let d = resolve_both(&s, &base_input());
    assert!(d.capture);
}

#[test]
fn device_force_enable_matrix() {
    let mut s = settings_with_v3();
    s.device_profiles.push(DeviceProfile {
        device_key: "vid_046d&pid_c52b".into(),
        name: "MX Master".into(),
        enabled: Some(true),
        step_size_px: Some(250.0),
        ..DeviceProfile::default()
    });

    // Global kill switch, legacy exclusions, Windows-app auto-disable and
    // disabled profile bindings are all overridden by a forced device.
    let mut disabled = s.clone();
    disabled.enabled = false;
    let d = resolve_both(&disabled, &base_input());
    assert!(d.capture, "forced device overrides global kill switch");
    assert_eq!(d.effective.step_size_px, 250.0);

    let mut excluded = s.clone();
    excluded.excluded_apps = vec!["chrome.exe".into()];
    assert!(
        resolve_both(&excluded, &base_input()).capture,
        "forced device overrides exclusions"
    );

    let mut windows_app = base_input();
    windows_app.target_windows_app = true;
    assert!(
        resolve_both(&s, &windows_app).capture,
        "forced device overrides auto-disable Windows apps"
    );
    let mut unforced = s.clone();
    unforced.device_profiles.clear();
    assert_eq!(
        resolve_both(&unforced, &windows_app).pass,
        Some(PassReason::WindowsNativeApp)
    );

    let mut app_disabled = s.clone();
    app_disabled.set_app_profile("chrome.exe", PROFILE_DISABLED);
    let d = resolve_both(&app_disabled, &base_input());
    assert!(d.capture, "forced device overrides a disabled app binding");

    let mut monitor_disabled = s.clone();
    monitor_disabled.monitor_profiles.push(MonitorProfile {
        device_name: r"\\.\DISPLAY1".into(),
        friendly_name: "Primary".into(),
        profile_id: PROFILE_DISABLED.into(),

        ..Default::default()
    });
    assert!(resolve_both(&monitor_disabled, &base_input()).capture);

    let mut app_monitor_disabled = s.clone();
    app_monitor_disabled
        .app_monitor_profiles
        .push(AppMonitorProfile {
            process_name: "chrome".into(),
            device_name: r"\\.\DISPLAY1".into(),
            friendly_name: "Primary".into(),
            profile_id: PROFILE_DISABLED.into(),

            ..Default::default()
        });
    assert!(resolve_both(&app_monitor_disabled, &base_input()).capture);

    // Game mode still wins over force-enable (raw input in known games).
    let mut game = s.clone();
    game.game_mode_known_apps = vec!["chrome.exe".into()];
    let d = resolve_both(&game, &base_input());
    assert!(!d.capture);
    assert_eq!(d.pass, Some(PassReason::GameMode));

    // Elevated targets and SmoothScroll's own windows also still pass.
    let mut elevated = base_input();
    elevated.target_elevated = true;
    assert_eq!(
        resolve_both(&s, &elevated).pass,
        Some(PassReason::TargetElevated)
    );
    let mut own = base_input();
    own.own_window = true;
    assert_eq!(resolve_both(&s, &own).pass, Some(PassReason::OwnWindow));

    // Device enabled:false bypasses raw even when smoothing is enabled.
    let mut bypass = s.clone();
    bypass.device_profiles[0].enabled = Some(false);
    let d = resolve_both(&bypass, &base_input());
    assert!(!d.capture);
    assert_eq!(d.pass, Some(PassReason::DeviceBypass));
}

#[test]
fn profile_overlays_zoom_and_vertical_conversion_fields_once() {
    let mut s = settings_with_v3();
    s.smooth_zoom = false;
    s.zoom_invert = false;
    s.zoom_sensitivity = 1.0;
    let mut p = ScrollProfile::default();
    p.id = "p_zoom".into();
    p.name = "Zoom".into();
    p.smooth_zoom = true;
    p.zoom_invert = true;
    p.zoom_sensitivity = 2.0;
    p.vertical_to_horizontal = true;
    p.horizontal_smoothness = true;
    s.profiles.push(p);
    s.set_app_profile("chrome.exe", "p_zoom");

    // The profile turns zoom on even though the global switch is off, and
    // its invert/sensitivity fields are overlaid exactly once.
    let mut ctrl = base_input();
    ctrl.modifiers.ctrl = true;
    let d = resolve_both(&s, &ctrl);
    assert!(d.capture);
    assert!(d.flags.zoom);
    assert_eq!(d.delta, -120.0);
    assert!(d.effective.smooth_zoom);
    assert!(d.effective.zoom_invert);
    assert_eq!(d.effective.zoom_sensitivity, 2.0);
    assert!((d.effective.speed_scale - 2.0).abs() < 1e-9);

    // The profile's vertical_to_horizontal flag converts plain input.
    let d = resolve_both(&s, &base_input());
    assert!(d.capture);
    assert_eq!(d.axis, Axis::Horizontal);
    assert!(d.flags.vertical_to_horizontal);
    assert!(d.effective.vertical_to_horizontal);

    // Processes without a profile still use the global defaults.
    let mut other = base_input();
    other.process_name = "notepad.exe";
    let d = resolve_both(&s, &other);
    assert_eq!(d.axis, Axis::Vertical);
    assert!(!d.effective.vertical_to_horizontal);
    assert!(!d.effective.smooth_zoom);
}

#[test]
fn ctrl_zoom_raw_check_uses_overlaid_output_mode() {
    let mut ctrl = base_input();
    ctrl.modifiers.ctrl = true;

    // Global SmoothPulses + profile Raw + profile smooth_zoom: the profile Raw
    // mode must pass Ctrl+wheel through (ZoomDisabled), not zoom.
    let mut s = settings_with_v3();
    s.wheel_output_mode = WheelOutputMode::SmoothPulses;
    s.smooth_zoom = false;
    let mut p = ScrollProfile::default();
    p.id = "p_raw".into();
    p.name = "Raw".into();
    p.wheel_output_mode = WheelOutputMode::Raw;
    p.smooth_zoom = true;
    p.zoom_sensitivity = 2.0;
    s.profiles.push(p);
    s.set_app_profile("chrome.exe", "p_raw");
    let d = resolve_both(&s, &ctrl);
    assert!(!d.capture);
    assert_eq!(d.pass, Some(PassReason::ZoomDisabled));

    // Global Raw + profile SmoothPulses + profile smooth_zoom: the profile
    // override re-enables zoom despite the global Raw setting.
    let mut s = settings_with_v3();
    s.wheel_output_mode = WheelOutputMode::Raw;
    s.smooth_zoom = false;
    let mut p = ScrollProfile::default();
    p.id = "p_smooth".into();
    p.name = "Smooth".into();
    p.wheel_output_mode = WheelOutputMode::SmoothPulses;
    p.smooth_zoom = true;
    s.profiles.push(p);
    s.set_app_profile("chrome.exe", "p_smooth");
    let d = resolve_both(&s, &ctrl);
    assert!(d.capture);
    assert!(d.flags.zoom);
    assert_eq!(d.effective.wheel_output_mode, WheelOutputMode::SmoothPulses);
}

#[test]
fn whole_notch_and_suspend_resolve_to_normalised_engine_modes() {
    // Discrete-wheel app: whole-notch compatibility mode, q=120, no V3.
    let mut s = settings_with_v3(); // Pulse + Fine would otherwise be V3
    s.discrete_wheel_apps = vec!["chrome.exe".into()];
    let d = resolve_both(&s, &base_input());
    assert!(d.capture);
    assert_eq!(d.effective.engine_mode, EngineMode::WholeNotch);
    assert_eq!(d.effective.motion_mode, MotionMode::Legacy);
    assert_eq!(d.effective.quantum, 120);
    assert!(d.effective.output.whole_notch);
    assert!(d.effective.output.skip_legacy_accel);
    assert_eq!(d.effective.easing_mode, EasingMode::QuinticOut);
    assert!(!d.effective.v3_active());

    // Safety mode forces the legacy engine: 12-unit output even with Fine
    // precision, QuinticOut, no physics-like acceleration/flick.
    let mut s = settings_with_v3();
    s.suspend_v3_motion = true;
    let d = resolve_both(&s, &base_input());
    assert!(d.capture);
    assert_eq!(d.effective.engine_mode, EngineMode::Legacy);
    assert_eq!(d.effective.quantum, 12);
    assert_eq!(d.effective.easing_mode, EasingMode::QuinticOut);
    assert!(!d.effective.output.physics_like);
    assert!(!d.effective.output.flick_momentum);

    // Default Physics + Fine resolves to V3 Physics with q=1.
    let d = resolve_both(&AppSettings::default(), &base_input());
    assert_eq!(d.effective.engine_mode, EngineMode::Physics);
    assert_eq!(d.effective.quantum, 1);
    assert!(d.effective.v3_active());
    assert!(d.effective.output.physics_like);
}

#[test]
fn resolved_config_matches_direct_settings_resolution() {
    // `from_settings` (engine/oracle tests) and routing's global path must
    // agree on the resolved mode/policy/quantum/easing for every global
    // configuration; profiles are routing-only overlays.
    let inputs = [
        AppSettings::default(),
        settings_with_v3(),
        {
            let mut s = settings_with_v3();
            s.suspend_v3_motion = true;
            s
        },
        {
            let mut s = settings_with_v3();
            s.wheel_output_mode = WheelOutputMode::PreserveWholeNotches;
            s
        },
        {
            let mut s = AppSettings::default();
            s.engine_timing = EngineTiming::Legacy;
            s
        },
        {
            let mut s = AppSettings::default();
            s.animation_time_enabled = false;
            s
        },
    ];
    for s in inputs {
        let direct = EffectiveConfig::from_settings(&s);
        let routed = resolve_both(&s, &base_input()).effective;
        assert_eq!(direct.engine_mode, routed.engine_mode);
        assert_eq!(direct.motion_mode, routed.motion_mode);
        assert_eq!(direct.quantum, routed.quantum);
        assert_eq!(direct.output, routed.output);
        assert_eq!(direct.easing_mode, routed.easing_mode);
        assert_eq!(direct.animation_easing, routed.animation_easing);
        assert_eq!(direct.v3_active(), routed.v3_active());
    }
}

#[test]
fn canonical_process_key_cow_fast_paths_and_exact_equivalence() {
    use crate::settings::{canonical_process_key, canonical_process_key_cow};
    use std::borrow::Cow;

    // Already-lowercase names (including trims/quotes/paths/`.exe`) borrow
    // from the input: no allocation on the common hook path.
    let borrowed: &[(&str, &str)] = &[
        ("chrome", "chrome"),
        ("chrome.exe", "chrome"),
        ("  chrome.exe  ", "chrome"),
        ("msedge", "msedge"),
        (
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            "chrome",
        ),
        (r"D:\Apps\notes", "notes"),
        ("\"chrome\"", "chrome"),
        ("foo.exe.EXE", "foo.exe"),
        ("", ""),
        ("   ", ""),
        ("\"\"", ""),
        ("C:\\", ""),
    ];
    for &(name, expected) in borrowed {
        let key = canonical_process_key_cow(name);
        assert!(
            matches!(key, Cow::Borrowed(_)),
            "{name:?} should borrow, got {key:?}"
        );
        assert_eq!(key, expected, "{name:?}");
        assert_eq!(canonical_process_key(name), expected, "{name:?}");
    }

    // Uppercase inputs allocate the lowercased key; result still matches the
    // owned canonical form exactly.
    let owned: &[(&str, &str)] = &[
        ("CHROME.EXE", "chrome"),
        ("Chrome", "chrome"),
        ("\"Chrome.EXE\"", "chrome"),
        (
            r"C:\Program Files\Google\Chrome\Application\Chrome.EXE",
            "chrome",
        ),
        ("MSEDGE", "msedge"),
        ("Foo.Exe", "foo"),
        ("Foo.exe.EXE", "foo.exe"),
    ];
    for &(name, expected) in owned {
        let key = canonical_process_key_cow(name);
        assert!(
            matches!(key, Cow::Owned(_)),
            "{name:?} should lowercase into an owned key, got {key:?}"
        );
        assert_eq!(key, expected, "{name:?}");
        assert_eq!(canonical_process_key(name), expected, "{name:?}");
    }
}

#[test]
fn resolve_profile_choice_keeps_legacy_unsanitized_app_key_fallback() {
    let mut s = settings_with_v3();
    let mut p_app = ScrollProfile::default();
    p_app.id = "p_app".into();
    p_app.name = "App".into();
    p_app.step_size_px = 200.0;
    s.profiles = vec![p_app];
    // Unsanitized legacy config: uppercase/path/`.exe` key that `sanitize()`
    // would normally have canonicalized.
    s.app_profiles
        .insert("Chrome.EXE".to_owned(), "p_app".to_owned());

    for process in [
        "chrome",
        "chrome.exe",
        "CHROME.EXE",
        r"C:\Program Files\Google\Chrome\Application\chrome.exe",
    ] {
        match resolve_profile_choice(&s, process, r"\\.\DISPLAY1") {
            ProfileChoice::Profile(p) => {
                assert_eq!(p.id, "p_app", "process {process:?}");
                assert_eq!(p.step_size_px, 200.0, "process {process:?}");
            }
            other => panic!("process {process:?} resolved to {other:?}"),
        }
    }
}

#[test]
fn unsanitized_profile_ids_are_rejected_and_duplicates_first_wins() {
    // Routing must stay safe even before sanitize(): resolved IDs are matched
    // trimmed, empty/reserved IDs never select a profile, and duplicate IDs
    // deterministically resolve to the first profile (matching sanitize).
    let mut s = settings_with_v3();
    let mut disabled_id = ScrollProfile::default();
    disabled_id.id = PROFILE_DISABLED.into();
    disabled_id.step_size_px = 500.0;
    let mut empty_id = ScrollProfile::default();
    empty_id.id = String::new();
    empty_id.step_size_px = 600.0;
    let mut first = ScrollProfile::default();
    first.id = " p ".into();
    first.step_size_px = 100.0;
    let mut second = ScrollProfile::default();
    second.id = "p".into();
    second.step_size_px = 200.0;
    s.profiles = vec![disabled_id, empty_id, first, second];
    s.app_profiles.insert("chrome".into(), "p".into());
    s.app_profiles.insert("empty".into(), "".into());
    s.app_profiles
        .insert("disabledid".into(), PROFILE_DISABLED.into());
    s.app_profiles.insert("padded".into(), "  p  ".into());

    let chrome = resolve_both(&s, &base_input());
    assert!(chrome.capture);
    assert_eq!(
        chrome.effective.step_size_px, 100.0,
        "first duplicate profile wins"
    );

    // A binding to the reserved sentinel is the disabled state, never the
    // profile that happens to carry that ID.
    let mut disabled_name = base_input();
    disabled_name.process_name = "disabledid.exe";
    let d = resolve_both(&s, &disabled_name);
    assert!(!d.capture);
    assert_eq!(d.pass, Some(PassReason::AppProfileDisabled));

    // A binding to an empty profile ID cannot select the empty-ID profile; it
    // falls through to the global config.
    let mut empty_name = base_input();
    empty_name.process_name = "empty.exe";
    let d = resolve_both(&s, &empty_name);
    assert!(d.capture);
    assert_eq!(d.effective.step_size_px, 120.0);

    // Padded profile IDs still resolve after trimming.
    let mut padded = base_input();
    padded.process_name = "padded.exe";
    let d = resolve_both(&s, &padded);
    assert!(d.capture);
    assert_eq!(d.effective.step_size_px, 100.0);

    assert!(s.profile_by_id("").is_none());
    assert!(s.profile_by_id(PROFILE_DISABLED).is_none());
    assert_eq!(s.profile_by_id(" p ").unwrap().step_size_px, 100.0);

    // After sanitize the same bindings resolve identically (invalid profiles
    // dropped, first duplicate kept, sentinel bindings preserved).
    s.sanitize();
    assert_eq!(
        resolve_both(&s, &base_input()).effective.step_size_px,
        100.0
    );
    let d = resolve_both(&s, &disabled_name);
    assert!(!d.capture);
    assert_eq!(d.pass, Some(PassReason::AppProfileDisabled));
}

#[test]
fn modifier_passthrough_applies_to_horizontal_axis() {
    let mut horizontal = base_input();
    horizontal.axis = Axis::Horizontal;

    // Without passthrough, physical horizontal Alt/Ctrl wheel is smoothed
    // horizontally: neither Alt precision nor Ctrl zoom applies to it.
    let mut s = settings_with_v3();
    s.smooth_zoom = true;
    s.zoom_sensitivity = 2.0;
    let mut alt = horizontal.clone();
    alt.modifiers.alt = true;
    let d = resolve_both(&s, &alt);
    assert!(d.capture);
    assert_eq!(d.axis, Axis::Horizontal);
    assert_eq!(d.delta, 120.0);
    assert!(!d.flags.precise_scroll);
    assert!(!d.flags.zoom);
    assert_eq!(d.effective.speed_scale, 1.0);

    let mut ctrl = horizontal.clone();
    ctrl.modifiers.ctrl = true;
    let d = resolve_both(&s, &ctrl);
    assert!(
        d.capture,
        "Ctrl has no zoom meaning on physical horizontal input"
    );
    assert_eq!(d.axis, Axis::Horizontal);
    assert_eq!(d.delta, 120.0);
    assert!(!d.flags.zoom);
    assert_eq!(d.effective.speed_scale, 1.0);

    // With Alt passthrough enabled, Alt+horizontal wheel passes through raw.
    s.modifier_passthrough.alt = true;
    let d = resolve_both(&s, &alt);
    assert!(!d.capture);
    assert_eq!(d.pass, Some(PassReason::AltPassthrough));

    // With Ctrl passthrough enabled, Ctrl+horizontal wheel passes through raw.
    s.modifier_passthrough.ctrl = true;
    let d = resolve_both(&s, &ctrl);
    assert!(!d.capture);
    assert_eq!(d.pass, Some(PassReason::CtrlPassthrough));

    // Combined chords: Ctrl passthrough wins when both are enabled; with only
    // Alt passthrough the Alt chord still passes.
    let mut both = horizontal.clone();
    both.modifiers.ctrl = true;
    both.modifiers.alt = true;
    s.modifier_passthrough.alt = false;
    let d = resolve_both(&s, &both);
    assert!(!d.capture);
    assert_eq!(d.pass, Some(PassReason::CtrlPassthrough));
    s.modifier_passthrough.ctrl = false;
    s.modifier_passthrough.alt = true;
    let d = resolve_both(&s, &both);
    assert!(!d.capture);
    assert_eq!(d.pass, Some(PassReason::AltPassthrough));

    // The chord policy is checked before the horizontal-smoothing opt-out, so
    // an explicit passthrough still reports the passthrough reason.
    s.horizontal_smoothness = false;
    let d = resolve_both(&s, &alt);
    assert!(!d.capture);
    assert_eq!(d.pass, Some(PassReason::AltPassthrough));
}

#[test]
fn alt_precision_follows_vertical_gesture_and_not_alt_shift() {
    // Alt-alone precision is keyed to the vertical wheel gesture, so it also
    // scales an app/profile vertical-to-horizontal conversion.
    let mut s = settings_with_v3();
    s.vertical_to_horizontal_apps = vec!["chrome.exe".into()];
    let mut alt = base_input();
    alt.modifiers.alt = true;
    let d = resolve_both(&s, &alt);
    assert!(d.capture);
    assert_eq!(d.axis, Axis::Horizontal);
    assert_eq!(d.delta, -120.0);
    assert!(d.flags.vertical_to_horizontal);
    assert!(d.flags.precise_scroll);
    assert!((d.effective.speed_scale - 0.35).abs() < 1e-9);

    // The same holds for the profile flag.
    let mut s = settings_with_v3();
    let mut p = ScrollProfile::default();
    p.id = "p_v2h".into();
    p.name = "V2H".into();
    p.vertical_to_horizontal = true;
    p.horizontal_smoothness = true;
    s.profiles.push(p);
    s.set_app_profile("chrome.exe", "p_v2h");
    let d = resolve_both(&s, &alt);
    assert!(d.capture);
    assert_eq!(d.axis, Axis::Horizontal);
    assert!(d.flags.vertical_to_horizontal);
    assert!(d.flags.precise_scroll);
    assert!((d.effective.speed_scale - 0.35).abs() < 1e-9);

    // Alt+Shift + ConvertToHorizontal is not Alt-alone: the conversion still
    // happens but precision does not apply (the asymmetry is the chord, not
    // the conversion path).
    let mut s = settings_with_v3();
    s.shift_wheel_behavior = ShiftWheelBehavior::ConvertToHorizontal;
    let mut alt_shift = base_input();
    alt_shift.modifiers.alt = true;
    alt_shift.modifiers.shift = true;
    let d = resolve_both(&s, &alt_shift);
    assert!(d.capture);
    assert_eq!(d.axis, Axis::Horizontal);
    assert!(d.flags.shift_converted);
    assert!(!d.flags.precise_scroll);
    assert_eq!(d.effective.speed_scale, 1.0);

    // Shift alone converts without precision as well.
    let mut shift_only = base_input();
    shift_only.modifiers.shift = true;
    let d = resolve_both(&s, &shift_only);
    assert!(d.capture);
    assert_eq!(d.axis, Axis::Horizontal);
    assert!(d.flags.shift_converted);
    assert!(!d.flags.precise_scroll);
    assert_eq!(d.effective.speed_scale, 1.0);

    // Alt-alone with Shift conversion configured but Shift not held stays
    // vertical and keeps precision.
    let d = resolve_both(&s, &alt);
    assert!(d.capture);
    assert_eq!(d.axis, Axis::Vertical);
    assert_eq!(d.delta, 120.0);
    assert!(!d.flags.shift_converted);
    assert!(d.flags.precise_scroll);
    assert!((d.effective.speed_scale - 0.35).abs() < 1e-9);
}

#[test]
fn raw_and_whole_notch_interact_with_zoom_and_touchpad() {
    // Ctrl+zoom in a discrete-wheel app is captured as zoom, but whole-notch
    // output quantises the zoom-scaled target to whole 120-unit steps.
    let mut s = settings_with_v3();
    s.discrete_wheel_apps = vec!["reaper.exe".into()];
    s.smooth_zoom = true;
    s.zoom_sensitivity = 2.0;
    let mut ctrl = base_input();
    ctrl.process_name = "reaper.exe";
    ctrl.modifiers.ctrl = true;
    let d = resolve_both(&s, &ctrl);
    assert!(d.capture);
    assert!(d.flags.zoom);
    assert!(d.flags.discrete_wheel);
    assert_eq!(
        d.effective.wheel_output_mode,
        WheelOutputMode::PreserveWholeNotches
    );
    assert_eq!(d.effective.engine_mode, EngineMode::WholeNotch);
    assert_eq!(d.effective.quantum, 120);
    assert_eq!(d.effective.speed_scale, 2.0);

    // Raw + Ctrl+zoom passes through raw (ZoomDisabled) even when smooth zoom
    // is enabled: Raw wins over dedicated zoom.
    let mut raw = settings_with_v3();
    raw.wheel_output_mode = WheelOutputMode::Raw;
    raw.smooth_zoom = true;
    let mut ctrl_chrome = base_input();
    ctrl_chrome.modifiers.ctrl = true;
    let d = resolve_both(&raw, &ctrl_chrome);
    assert!(!d.capture);
    assert_eq!(d.pass, Some(PassReason::ZoomDisabled));

    // Raw + vertical-to-horizontal conversion: the converted event is still
    // captured (conversion is explicit) and resolves through the Legacy 12-unit
    // fallback instead of the configured Physics engine, because V3 requires
    // SmoothPulses output.
    let mut raw_v2h = AppSettings::default();
    raw_v2h.wheel_output_mode = WheelOutputMode::Raw;
    raw_v2h.vertical_to_horizontal_apps = vec!["chrome.exe".into()];
    let d = resolve_both(&raw_v2h, &base_input());
    assert!(d.capture);
    assert_eq!(d.axis, Axis::Horizontal);
    assert_eq!(d.delta, -120.0);
    assert!(d.flags.vertical_to_horizontal);
    assert_eq!(d.effective.wheel_output_mode, WheelOutputMode::Raw);
    assert_eq!(d.effective.engine_mode, EngineMode::Legacy);
    assert_eq!(d.effective.quantum, 12);
    assert_eq!(d.effective.easing_mode, EasingMode::QuinticOut);
    assert!(!d.effective.v3_active());
    assert!(!d.effective.output.whole_notch);
    assert!(!d.effective.output.physics_like);

    // Raw + Shift conversion behaves the same way.
    let mut raw_shift = AppSettings::default();
    raw_shift.wheel_output_mode = WheelOutputMode::Raw;
    raw_shift.shift_wheel_behavior = ShiftWheelBehavior::ConvertToHorizontal;
    let mut shift = base_input();
    shift.modifiers.shift = true;
    let d = resolve_both(&raw_shift, &shift);
    assert!(d.capture);
    assert!(d.flags.shift_converted);
    assert_eq!(d.effective.engine_mode, EngineMode::Legacy);
    assert_eq!(d.effective.quantum, 12);

    // Raw + touchpad: enabling touchpad smoothing does not defeat Raw; the
    // touchpad toggle is still checked first, so a disabled toggle reports it.
    let mut raw_tp = settings_with_v3();
    raw_tp.wheel_output_mode = WheelOutputMode::Raw;
    raw_tp.touchpad_smoothing_enabled = true;
    let mut tp = base_input();
    tp.source = InputSource::Touchpad;
    tp.delta = 24;
    let d = resolve_both(&raw_tp, &tp);
    assert!(!d.capture);
    assert_eq!(d.pass, Some(PassReason::RawOutputMode));
    raw_tp.touchpad_smoothing_enabled = false;
    let d = resolve_both(&raw_tp, &tp);
    assert!(!d.capture);
    assert_eq!(d.pass, Some(PassReason::TouchpadSmoothingOff));

    // Touchpad in a discrete-wheel app gets whole-notch output too.
    let mut tp_discrete = settings_with_v3();
    tp_discrete.touchpad_smoothing_enabled = true;
    tp_discrete.discrete_wheel_apps = vec!["chrome.exe".into()];
    let d = resolve_both(&tp_discrete, &tp);
    assert!(d.capture);
    assert!(d.flags.touchpad);
    assert!(d.flags.discrete_wheel);
    assert_eq!(d.effective.engine_mode, EngineMode::WholeNotch);
    assert_eq!(d.effective.quantum, 120);
}

#[test]
fn touchpad_pixel_multiplier_is_applied_once() {
    // The pixel multiplier scales the routed delta once; it must not also be
    // folded into the effective speed scale (that squared it: 1.5x became
    // 2.25x). Instant mode makes the emitted total deterministic:
    // step 144 * delta 24 * 1.5 / 120 = 43.2 -> 43.
    let mut s = settings_with_v3();
    s.touchpad_smoothing_enabled = true;
    s.touchpad_pixel_multiplier = 1.5;
    s.respect_reduce_motion = RespectReduceMotion::Always;
    let mut input = base_input();
    input.source = InputSource::Touchpad;
    input.delta = 24;
    let d = resolve_both(&s, &input);
    assert!(d.capture);
    assert_eq!(d.delta, 36.0);
    assert_eq!(d.effective.speed_scale, 1.0);
    assert_eq!(d.effective.quantum, 1);
    assert!(d.effective.instant);
    let mut engine = crate::engine::ScrollEngine::new();
    engine.on_wheel(d.axis, d.delta, 0.0, &d.effective, d.source);
    let total: i32 = engine.step(8.333, 8.333).iter().map(|o| o.delta).sum();
    assert_eq!(total, 36, "pixel multiplier must be applied exactly once");
    assert!(!engine.has_pending());
}

#[test]
fn set_app_monitor_profile_update_preserves_unknown_fields() {
    let mut s = settings_with_v3();
    let mut p = ScrollProfile::default();
    p.id = "p1".into();
    p.name = "P1".into();
    s.profiles.push(p);
    let mut binding = AppMonitorProfile {
        process_name: "chrome".into(),
        device_name: r"\\.\DISPLAY1".into(),
        friendly_name: "Old".into(),
        profile_id: "p1".into(),
        ..Default::default()
    };
    binding
        .extra
        .insert("future_binding_field".into(), serde_json::json!(7));
    s.app_monitor_profiles.push(binding);

    // Updating the existing binding mutates it in place, so its unknown fields
    // survive; a new binding starts with an empty extra map.
    set_app_monitor_profile(&mut s, "Chrome.EXE", r"\\.\DISPLAY1", "New", "p1");
    set_app_monitor_profile(&mut s, "Chrome.EXE", r"\\.\DISPLAY2", "Second", "p1");
    assert_eq!(s.app_monitor_profiles.len(), 2);
    let updated = s
        .app_monitor_profiles
        .iter()
        .find(|b| b.device_name == r"\\.\DISPLAY1")
        .unwrap();
    assert_eq!(updated.process_name, "chrome");
    assert_eq!(updated.friendly_name, "New");
    assert_eq!(updated.profile_id, "p1");
    assert_eq!(
        updated.extra.get("future_binding_field"),
        Some(&serde_json::json!(7))
    );
    let added = s
        .app_monitor_profiles
        .iter()
        .find(|b| b.device_name == r"\\.\DISPLAY2")
        .unwrap();
    assert_eq!(added.process_name, "chrome");
    assert_eq!(added.profile_id, "p1");
    assert!(added.extra.is_empty());
}

// -----------------------------------------------------------------------
// Audit 2026-12-31 F4: precomputed RoutingIndex / cached routing fast path.
// -----------------------------------------------------------------------

/// Config above [`ROUTING_INDEX_THRESHOLD`] with a mix of canonical,
/// duplicated, reserved, dangling, unsanitized-alias and mixed-case entries so
/// the indexed path exercises every lookup kind (and the cache path is used).
fn big_routing_settings() -> AppSettings {
    let mut s = settings_with_v3(); // Pulse + precision Unit
    s.excluded_apps = (0..200).map(|i| format!("excl{i}.exe")).collect();
    s.game_mode_known_apps
        .extend((0..120).map(|i| format!("game{i}.exe")));
    s.discrete_wheel_apps = (0..80).map(|i| format!("dw{i}.exe")).collect();
    s.vertical_to_horizontal_apps = (0..80).map(|i| format!("vh{i}.exe")).collect();
    // Profiles: canonical, whitespace-padded, reserved, duplicate-after-trim,
    // and uppercase IDs (IDs are trimmed, not lowercased).
    for (i, id) in ["p0", "p1", " p2 ", "p3", "__disabled__", "p0", "P4", "p5"]
        .iter()
        .enumerate()
    {
        let mut p = ScrollProfile::default();
        p.id = (*id).to_owned();
        p.name = format!("Profile {i}");
        p.step_size_px = 100.0 + i as f64 * 10.0;
        p.motion_options.physics = i % 2 == 0;
        p.motion_options
            .extra
            .insert("future_knob".into(), serde_json::json!({"n": i}));
        s.profiles.push(p);
    }
    s.app_profiles.insert("chrome".into(), "p1".into());
    s.app_profiles.insert("Chrome.exe".into(), "p3".into());
    s.app_profiles.insert("app0".into(), "p2".into());
    s.app_profiles.insert("app1".into(), "p3".into());
    s.app_profiles.insert("alias".into(), "p5".into());
    s.app_profiles.insert(
        "disabledapp".into(),
        crate::settings::PROFILE_DISABLED.into(),
    );
    s.app_profiles.insert("dangling".into(), "missing".into());
    s.app_profiles.insert("  padded  ".into(), "p0".into());
    for (proc, dev, pid) in [
        ("app0", r"\\.\DISPLAY1", "p2"),
        ("app1", r"\\.\DISPLAY2", "p3"),
        ("app2", r"\\.\DISPLAY1", "missing"),
        ("app3", r"\\.\display2", crate::settings::PROFILE_DISABLED),
        ("app4", r"\\.\DISPLAY2", "p4"),
        ("game0", r"\\.\DISPLAY1", "p1"),
    ] {
        s.app_monitor_profiles.push(AppMonitorProfile {
            process_name: proc.into(),
            device_name: dev.into(),
            friendly_name: "m".into(),
            profile_id: pid.into(),
            ..Default::default()
        });
    }
    // Unsanitized uppercase binding process_name: the app+monitor lookup
    // compares the binding key exactly against the canonical wanted key, so
    // this binding must not match and routing falls through to app/global.
    s.app_monitor_profiles.push(AppMonitorProfile {
        process_name: "Chrome.EXE".into(),
        device_name: r"\\.\DISPLAY1".into(),
        friendly_name: "m".into(),
        profile_id: "p0".into(),
        ..Default::default()
    });
    s.monitor_profiles.push(MonitorProfile {
        device_name: r"\\.\DISPLAY1".into(),
        friendly_name: "primary".into(),
        profile_id: "p1".into(),
        ..Default::default()
    });
    s.monitor_profiles.push(MonitorProfile {
        device_name: r"\\.\DISPLAY2".into(),
        friendly_name: "secondary".into(),
        profile_id: crate::settings::PROFILE_DISABLED.into(),
        ..Default::default()
    });
    s.monitor_profiles.push(MonitorProfile {
        device_name: r"\\.\DISPLAY3".into(),
        friendly_name: "third".into(),
        profile_id: "missing".into(),
        ..Default::default()
    });
    s.device_profiles.push(DeviceProfile {
        device_key: "vid_046d&pid_c52b".into(),
        enabled: Some(true),
        step_size_px: Some(250.0),
        ..Default::default()
    });
    s.device_profiles.push(DeviceProfile {
        device_key: "VID_0001&PID_0002".into(),
        enabled: Some(false),
        ..Default::default()
    });
    s
}

fn choice_tag(choice: ProfileChoice<'_>) -> String {
    match choice {
        ProfileChoice::Global => "global".into(),
        ProfileChoice::Disabled => "disabled".into(),
        ProfileChoice::MonitorDisabled => "monitor-disabled".into(),
        ProfileChoice::Profile(p) => format!("profile:{}:{}", p.id, p.step_size_px),
    }
}

fn sample_inputs() -> Vec<RouteInput<'static>> {
    let processes = [
        "app0.exe",
        "APP0.EXE",
        "C:\\Program Files\\App0.exe",
        "app1",
        "app2.exe",
        "app3.exe",
        "app4.exe",
        "chrome.exe",
        "Chrome.EXE",
        "C:\\Program Files\\Google\\Chrome.exe",
        "chrome",
        "weixin.exe",
        "game0.exe",
        "GAME0.EXE",
        "dw0.exe",
        "vh0.exe",
        "alias.exe",
        "disabledapp.exe",
        "dangling.exe",
        "padded.exe",
        "excl7.exe",
        "unknown.exe",
        "",
        "  spaced.exe  ",
    ];
    let monitors = [
        "",
        r"\\.\DISPLAY1",
        r"\\.\display1",
        r"\\.\DISPLAY2",
        r"\\.\DISPLAY3",
        r"\\.\DISPLAY9",
    ];
    let devices = [
        None,
        Some("vid_046d&pid_c52b"),
        Some("VID_046D&PID_C52B"),
        Some(" vid_046d&pid_c52b "),
        Some("vid_0001&pid_0002"),
        Some("unknown"),
        Some(""),
    ];
    let modifier_sets = [
        Modifiers::default(),
        Modifiers {
            ctrl: true,
            alt: false,
            shift: false,
            win: false,
        },
        Modifiers {
            ctrl: false,
            alt: true,
            shift: false,
            win: false,
        },
        Modifiers {
            ctrl: false,
            alt: false,
            shift: true,
            win: false,
        },
        Modifiers {
            ctrl: false,
            alt: false,
            shift: false,
            win: true,
        },
        Modifiers {
            ctrl: true,
            alt: true,
            shift: false,
            win: false,
        },
        Modifiers {
            ctrl: true,
            alt: false,
            shift: false,
            win: true,
        },
        Modifiers {
            ctrl: false,
            alt: true,
            shift: true,
            win: false,
        },
    ];
    let mut out = Vec::new();
    for (pi, process) in processes.iter().enumerate() {
        for (mi, monitor) in monitors.iter().enumerate() {
            for (di, device) in devices.iter().enumerate() {
                let k = pi * 31 + mi * 7 + di;
                out.push(RouteInput {
                    process_name: process,
                    monitor_device_name: monitor,
                    monitor_height_px: [0.0, 1080.0, 1440.0][k % 3],
                    device_key: *device,
                    modifiers: modifier_sets[k % modifier_sets.len()],
                    axis: if k % 2 == 0 {
                        Axis::Vertical
                    } else {
                        Axis::Horizontal
                    },
                    source: [
                        InputSource::Wheel,
                        InputSource::HighResWheel,
                        InputSource::Touchpad,
                    ][k % 3],
                    delta: [120, -120, 30, -30][k % 4],
                    target_elevated: k % 17 == 0,
                    target_windows_app: k % 13 == 0,
                    os_reduce_motion: k % 5 == 0,
                    own_window: k % 19 == 0,
                });
            }
        }
    }
    out
}

#[test]
fn routing_index_matches_direct_resolution_matrix() {
    let large = big_routing_settings();
    let mut large_sanitized = large.clone();
    large_sanitized.sanitize();
    let mut large_no_games = large.clone();
    large_no_games.game_mode_enabled = false;
    let mut small = settings_with_v3();
    small.app_profiles.insert("chrome".into(), "p1".into());
    small.monitor_profiles.push(MonitorProfile {
        device_name: r"\\.\DISPLAY1".into(),
        friendly_name: "m".into(),
        profile_id: "p1".into(),
        ..Default::default()
    });
    let mut p = ScrollProfile::default();
    p.id = "p1".into();
    p.name = "P1".into();
    small.profiles.push(p);
    let configs = [
        ("default", AppSettings::default()),
        ("small", small),
        ("large-unsanitized", large.clone()),
        ("large-sanitized", large_sanitized),
        ("large-no-games", large_no_games),
    ];
    let inputs = sample_inputs();
    for (name, settings) in &configs {
        assert!(
            name.starts_with("small")
                || *name == "default"
                || routing_surface_size(settings) >= 128,
            "{name}: expected large surface for cache path"
        );
        let index = RoutingIndex::from_settings(settings);
        for input in &inputs {
            let direct = super::resolve_route(settings, input);
            let indexed = super::resolve_route_indexed(settings, &index, input);
            assert_eq!(
                direct, indexed,
                "{name}: resolve_route vs resolve_route_indexed mismatch for process={:?} monitor={:?} device={:?}",
                input.process_name, input.monitor_device_name, input.device_key
            );
            let choice_direct = super::resolve_profile_choice(
                settings,
                input.process_name,
                input.monitor_device_name,
            );
            let choice_indexed = super::resolve_profile_choice_indexed(
                settings,
                &index,
                input.process_name,
                input.monitor_device_name,
            );
            assert_eq!(
                choice_tag(choice_direct),
                choice_tag(choice_indexed),
                "{name}: profile choice mismatch for process={:?} monitor={:?}",
                input.process_name,
                input.monitor_device_name
            );
        }
    }
}

#[test]
fn routing_index_cache_tracks_in_place_settings_edits() {
    // `resolve_route` caches the index per thread for large surfaces. The
    // cache key is a content fingerprint of exactly the indexed settings
    // fields, so in-place edits (the way the UI/runtime/tests mutate
    // `AppSettings`) must be observed; fields read live (profile contents,
    // monitor/device profiles, enabled, modifiers config) always are.
    let mut s = big_routing_settings();
    let mut input = base_input();
    input.process_name = "app0.exe";
    input.device_key = None;
    input.monitor_device_name = r"\\.\DISPLAY1";
    let fresh = |s: &AppSettings, input: &RouteInput<'_>| -> RouteDecision {
        super::resolve_route_indexed(s, &RoutingIndex::from_settings(s), input)
    };
    // app0 + DISPLAY1 -> app_monitor binding p2 (physics=true, step 120).
    let d = resolve_both(&s, &input);
    assert!(d.capture);
    assert_eq!(d.effective.engine_mode, EngineMode::Physics);
    assert_eq!(d.effective.step_size_px, 120.0);

    // 1. excluded_apps edit invalidates the cached index.
    s.excluded_apps.push("app0.exe".into());
    let d = resolve_both(&s, &input);
    assert_eq!(d.pass, Some(PassReason::AppExcluded));
    assert_eq!(super::resolve_route(&s, &input), fresh(&s, &input));
    s.excluded_apps.pop();

    // 2. game_mode_known_apps edit.
    s.game_mode_known_apps.push("app0.exe".into());
    let d = resolve_both(&s, &input);
    assert_eq!(d.pass, Some(PassReason::GameMode));
    assert_eq!(super::resolve_route(&s, &input), fresh(&s, &input));
    s.game_mode_known_apps.pop();

    // 3. discrete_wheel_apps edit.
    s.discrete_wheel_apps.push("app0.exe".into());
    let d = resolve_both(&s, &input);
    assert!(d.flags.discrete_wheel);
    assert_eq!(d.effective.engine_mode, EngineMode::WholeNotch);
    assert_eq!(super::resolve_route(&s, &input), fresh(&s, &input));
    s.discrete_wheel_apps.pop();

    // 4. vertical_to_horizontal_apps edit (plain vertical + Shift Preserve).
    s.vertical_to_horizontal_apps.push("app0.exe".into());
    let d = resolve_both(&s, &input);
    assert!(d.flags.vertical_to_horizontal);
    assert_eq!(d.axis, Axis::Horizontal);
    assert_eq!(super::resolve_route(&s, &input), fresh(&s, &input));
    s.vertical_to_horizontal_apps.pop();

    // 5. Profile ID rename invalidates the index: app0+monitor p2 and the app
    // binding p2 both go dangling; the monitor binding p1 (Pulse) wins.
    let old_id = s.profiles[2].id.clone();
    s.profiles[2].id = "p2-renamed".into();
    let d = resolve_both(&s, &input);
    // app0+monitor p2 and the app binding p2 both dangle; the monitor binding
    // p1 (profile index 1, step 110, profile defaults: physics=false,
    // QuinticOut) wins.
    assert_eq!(d.effective.engine_mode, EngineMode::Legacy);
    assert_eq!(d.effective.step_size_px, 110.0);
    assert_eq!(super::resolve_route(&s, &input), fresh(&s, &input));
    s.profiles[2].id = old_id;

    // 6. Profile *contents* change without an ID change: the index still maps
    // to the same slot and profile fields are read live from settings.
    s.profiles[2].motion_options.physics = false;
    let d = resolve_both(&s, &input);
    assert_ne!(d.effective.engine_mode, EngineMode::Physics);
    assert_eq!(super::resolve_route(&s, &input), fresh(&s, &input));
    s.profiles[2].motion_options.physics = true;

    // 7. app_profiles value edit: app+monitor p2 still wins for app0 on
    // DISPLAY1; on an unbound monitor it must be observed.
    let mut other_monitor = input.clone();
    other_monitor.monitor_device_name = r"\\.\DISPLAY9";
    let d = resolve_both(&s, &other_monitor);
    assert_eq!(d.effective.step_size_px, 120.0); // app binding app0 -> p2
    s.app_profiles.insert("app0".into(), "p5".into());
    let d = resolve_both(&s, &other_monitor);
    assert_eq!(d.effective.step_size_px, 170.0); // p5 is profile index 7
    assert_eq!(
        super::resolve_route(&s, &other_monitor),
        fresh(&s, &other_monitor)
    );
    s.app_profiles.insert("app0".into(), "p2".into());

    // 8. app_monitor_profiles edit (device + profile ID are fingerprinted).
    let old_pid = s.app_monitor_profiles[0].profile_id.clone();
    s.app_monitor_profiles[0].profile_id = "p5".into();
    let d = resolve_both(&s, &input);
    assert_eq!(d.effective.step_size_px, 170.0);
    assert_eq!(super::resolve_route(&s, &input), fresh(&s, &input));
    s.app_monitor_profiles[0].profile_id = old_pid;

    // 9. monitor_profiles / device_profiles / enabled are read live (not
    // cached); edits take effect with or without a rebuild. app9 has no app
    // or app+monitor binding, so DISPLAY1 resolves through the monitor list.
    let mut unbound = input.clone();
    unbound.process_name = "app9.exe";
    let d = resolve_both(&s, &unbound);
    assert_eq!(d.effective.step_size_px, 110.0); // monitor DISPLAY1 -> p1
    let old_monitor_id = s.monitor_profiles[0].profile_id.clone();
    s.monitor_profiles[0].profile_id = "p3".into();
    let d = resolve_both(&s, &unbound);
    assert_eq!(d.effective.step_size_px, 130.0); // p3 is profile index 3
    assert_eq!(super::resolve_route(&s, &unbound), fresh(&s, &unbound));
    s.monitor_profiles[0].profile_id = old_monitor_id;
    s.enabled = false;
    let d = resolve_both(&s, &input);
    assert_eq!(d.pass, Some(PassReason::Disabled));
    s.enabled = true;
    s.device_profiles[0].step_size_px = Some(333.0);
    let d = resolve_both(&s, &base_input());
    assert_eq!(d.effective.step_size_px, 333.0);
}

#[test]
fn routing_index_mismatched_settings_does_not_panic() {
    // `resolve_route_indexed` pairs a caller-held index with a settings
    // snapshot; a stale/mismatched index must degrade to "unknown profile"
    // fall-through rather than indexing out of bounds.
    let s = big_routing_settings();
    let index = RoutingIndex::from_settings(&s);
    let mut input = base_input();
    input.process_name = "app0.exe";
    input.device_key = None;
    input.monitor_device_name = r"\\.\DISPLAY1";
    let mut shrunk = s.clone();
    shrunk.profiles.clear();
    let d = super::resolve_route_indexed(&shrunk, &index, &input);
    assert!(d.capture, "mismatched index must not panic or drop capture");
    // All profile references now dangle -> global settings (device None).
    assert_eq!(
        d.effective.step_size_px, shrunk.step_size_px,
        "dangling profile references fall through to global config"
    );
    // Sanity: the same snapshot with a freshly built index agrees.
    assert_eq!(
        super::resolve_route_indexed(&shrunk, &RoutingIndex::from_settings(&shrunk), &input),
        d
    );
    // Profile choice helper with a mismatched index also falls through.
    assert!(matches!(
        super::resolve_profile_choice_indexed(&shrunk, &index, "app0.exe", r"\\.\DISPLAY1"),
        ProfileChoice::Global
    ));
}

#[test]
fn forced_device_skips_disabled_bindings_to_next_matching_profile() {
    let mut s = settings_with_v3();
    let mut app_profile = ScrollProfile::default();
    app_profile.id = "p_app".into();
    app_profile.name = "App".into();
    app_profile.step_size_px = 200.0;
    let mut mon_profile = ScrollProfile::default();
    mon_profile.id = "p_mon".into();
    mon_profile.name = "Monitor".into();
    mon_profile.step_size_px = 300.0;
    let mut appmon_profile = ScrollProfile::default();
    appmon_profile.id = "p_appmon".into();
    appmon_profile.name = "AppMon".into();
    appmon_profile.step_size_px = 400.0;
    s.profiles
        .extend([app_profile, mon_profile, appmon_profile]);

    // App+monitor disabled outranks an app profile for a normal device.
    s.set_app_profile("chrome.exe", "p_app");
    s.monitor_profiles.push(MonitorProfile {
        device_name: r"\\.\DISPLAY1".into(),
        friendly_name: "Primary".into(),
        profile_id: "p_mon".into(),
        ..Default::default()
    });
    s.app_monitor_profiles.push(AppMonitorProfile {
        process_name: "chrome".into(),
        device_name: r"\\.\DISPLAY1".into(),
        friendly_name: "Primary".into(),
        profile_id: PROFILE_DISABLED.into(),
        ..Default::default()
    });
    let disabled = resolve_both(&s, &base_input());
    assert!(!disabled.capture);
    assert_eq!(disabled.pass, Some(PassReason::AppProfileDisabled));

    // A force-enabled device skips the disabled app+monitor binding and uses
    // the next matching profile (app binding), not Global.
    s.device_profiles.push(DeviceProfile {
        device_key: "vid_046d&pid_c52b".into(),
        name: "Mouse".into(),
        enabled: Some(true),
        ..DeviceProfile::default()
    });
    let forced = resolve_both(&s, &base_input());
    assert!(forced.capture);
    assert_eq!(forced.effective.step_size_px, 200.0, "app profile");

    // A disabled app binding is skipped too: the monitor profile applies.
    s.set_app_profile("chrome.exe", PROFILE_DISABLED);
    let forced = resolve_both(&s, &base_input());
    assert!(forced.capture);
    assert_eq!(forced.effective.step_size_px, 300.0, "monitor profile");

    // All disabled bindings skipped -> Global defaults (step 144).
    s.monitor_profiles[0].profile_id = PROFILE_DISABLED.into();
    let forced = resolve_both(&s, &base_input());
    assert!(forced.capture);
    assert_eq!(forced.effective.step_size_px, 120.0, "global fallback");

    // Multiple matching app+monitor entries: forced skips the disabled first
    // entry and takes the next matching profile; normal resolution keeps the
    // first (disabled) binding.
    s.monitor_profiles.clear();
    s.set_app_profile("chrome.exe", "p_app");
    s.app_monitor_profiles.push(AppMonitorProfile {
        process_name: "chrome".into(),
        device_name: r"\\.\DISPLAY1".into(),
        friendly_name: "Primary".into(),
        profile_id: "p_appmon".into(),
        ..Default::default()
    });
    let forced = resolve_both(&s, &base_input());
    assert!(forced.capture);
    assert_eq!(forced.effective.step_size_px, 400.0, "next app+monitor");

    let mut normal = s.clone();
    normal.device_profiles.clear();
    let d = resolve_both(&normal, &base_input());
    assert!(!d.capture);
    assert_eq!(d.pass, Some(PassReason::AppProfileDisabled));
}

#[test]
fn shift_quick_scroll_bypasses_shift_and_vertical_to_horizontal_conversion() {
    let mut shift = base_input();
    shift.modifiers.shift = true;

    // Shift quick + ConvertToHorizontal: captured vertical quick scroll.
    let mut s = settings_with_v3();
    s.quick_scroll_modifier = QuickScrollModifier::Shift;
    s.quick_scroll_multiplier = 5.0;
    s.shift_wheel_behavior = ShiftWheelBehavior::ConvertToHorizontal;
    let d = resolve_both(&s, &shift);
    assert!(d.capture);
    assert!(d.flags.quick_scroll);
    assert!(!d.flags.shift_converted);
    assert!(!d.flags.vertical_to_horizontal);
    assert_eq!(d.axis, Axis::Vertical);
    assert_eq!(d.delta, 120.0);
    assert!((d.effective.speed_scale - 5.0).abs() < 1e-9);

    // Shift quick + global vertical_to_horizontal app list: still vertical.
    s.vertical_to_horizontal_apps = vec!["chrome.exe".into()];
    let d = resolve_both(&s, &shift);
    assert!(d.capture);
    assert!(d.flags.quick_scroll);
    assert!(!d.flags.shift_converted);
    assert!(!d.flags.vertical_to_horizontal);
    assert_eq!(d.axis, Axis::Vertical);
    assert_eq!(d.delta, 120.0);

    // Shift quick + profile vertical_to_horizontal flag: still vertical.
    let mut s_profile = settings_with_v3();
    s_profile.quick_scroll_modifier = QuickScrollModifier::Shift;
    s_profile.quick_scroll_multiplier = 5.0;
    s_profile.shift_wheel_behavior = ShiftWheelBehavior::ConvertToHorizontal;
    let mut p = ScrollProfile::default();
    p.id = "p_v2h".into();
    p.name = "V2H".into();
    p.vertical_to_horizontal = true;
    p.horizontal_smoothness = true;
    s_profile.profiles.push(p);
    s_profile.set_app_profile("chrome.exe", "p_v2h");
    let d = resolve_both(&s_profile, &shift);
    assert!(d.capture);
    assert!(d.flags.quick_scroll);
    assert!(!d.flags.shift_converted);
    assert!(!d.flags.vertical_to_horizontal);
    assert_eq!(d.axis, Axis::Vertical);
    assert_eq!(d.delta, 120.0);

    // Normal Shift without quick scroll still converts (both mechanisms).
    let mut normal = settings_with_v3();
    normal.shift_wheel_behavior = ShiftWheelBehavior::ConvertToHorizontal;
    let d = resolve_both(&normal, &shift);
    assert!(d.capture);
    assert!(!d.flags.quick_scroll);
    assert!(d.flags.shift_converted);
    assert_eq!(d.axis, Axis::Horizontal);
    assert_eq!(d.delta, -120.0);

    let mut normal_v2h = settings_with_v3();
    normal_v2h.vertical_to_horizontal_apps = vec!["chrome.exe".into()];
    let d = resolve_both(&normal_v2h, &shift);
    assert!(d.capture);
    assert!(!d.flags.quick_scroll);
    assert!(!d.flags.shift_converted);
    assert!(d.flags.vertical_to_horizontal);
    assert_eq!(d.axis, Axis::Horizontal);
    assert_eq!(d.delta, -120.0);

    // A quick modifier that does not match the held chord (Ctrl quick while
    // Shift is held) does not suppress conversion.
    let mut ctrl_quick = settings_with_v3();
    ctrl_quick.quick_scroll_modifier = QuickScrollModifier::Ctrl;
    ctrl_quick.shift_wheel_behavior = ShiftWheelBehavior::ConvertToHorizontal;
    let d = resolve_both(&ctrl_quick, &shift);
    assert!(d.capture);
    assert!(!d.flags.quick_scroll);
    assert!(d.flags.shift_converted);
    assert_eq!(d.axis, Axis::Horizontal);
    assert_eq!(d.delta, -120.0);
}
