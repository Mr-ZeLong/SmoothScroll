use super::*;

#[test]
fn live_settings_deserialize_and_roundtrip() {
    let sample = r#"{
      "settings_schema_version": 3,
      "enabled": true,
      "step_size_px": 120,
      "animation_time_ms": 360,
      "animation_time_enabled": true,
      "acceleration_max": 7,
      "max_velocity": 15.0,
      "tail_to_head_ratio": 3,
      "animation_easing": true,
      "easing_mode": "Pulse",
      "horizontal_smoothness": true,
      "shift_wheel_behavior": "ConvertToHorizontal",
      "wheel_output_mode": "SmoothPulses",
      "motion_options": {"precision":"unit","cancel_on_reversal":false,"detent_cadence":false,"physics":false,"adaptive":false,"flick_momentum":false},
      "horizontal_invert": false,
      "reverse_wheel_direction": false,
      "direction_sync_enabled": false,
      "start_with_os": true,
      "start_minimized": true,
      "language": "zh",
      "theme": "Dark",
      "enable_global_hotkey": true,
      "hotkey_accelerator": "Ctrl+Alt+S",
      "show_tray_icon_state": true,
      "excluded_apps": [],
      "engine_timing": "windows",
      "compositor_pacing": true,
      "suspend_v3_motion": false,
      "discrete_wheel_apps": [],
      "profiles": [],
      "app_profiles": {},
      "game_mode_enabled": true,
      "game_mode_known_apps": ["cs2.exe","javaw.exe"],
      "edge_scroll_enabled": false,
      "edge_scroll_zone_px": 40,
      "edge_scroll_max_notches_per_sec": 5.0,
      "edge_scroll_modifier_required": false,
      "edge_scroll_modifier": "Alt",
      "touchpad_smoothing_enabled": false,
      "touchpad_pixel_multiplier": 1.0,
      "touchpad_acceleration_factor": 1.0,
      "respect_reduce_motion": "Auto",
      "modifier_passthrough": {"ctrl": false, "alt": false, "clear_inertia_on_press": true},
      "smooth_zoom": false,
      "zoom_invert": false,
      "zoom_sensitivity": 1.0,
      "onboarding_completed_at": 1797582095,
      "auto_disable_windows_apps": true,
      "monitor_profiles": [],
      "app_monitor_profiles": [],
      "force_enable_all_apps": true,
      "active_profile": "default",
      "coast_brake_on_reversal": false,
      "max_speed_px_s": null,
      "high_res_soft_knee_boost": 0.0,
      "high_res_grab_grace_ms": 0,
      "screen_span_scale": false,
      "precise_scroll_multiplier": 0.35,
      "quick_scroll_multiplier": 2.5,
      "quick_scroll_modifier": "none",
      "device_profiles": [],
      "vertical_to_horizontal_apps": [],
      "dismissed_announcement_id": null
    }"#;
    let settings: AppSettings = serde_json::from_str(sample).unwrap();
    assert!(settings.enabled);
    // Pre-preset-removal configs have no style marker and stay legacy-only
    // until the app runs the one-time migration.
    assert_eq!(settings.style_default_version, 0);
    assert_eq!(settings.motion_mode(), MotionMode::Pulse);
    assert_eq!(settings.motion_options.precision, Precision::Unit);
    assert!(settings.v3_native_active());
    assert_eq!(settings.hotkey_accelerator, "Ctrl+Alt+S");
    let json = serde_json::to_string(&settings).unwrap();
    let again: AppSettings = serde_json::from_str(&json).unwrap();
    assert_eq!(settings, again);
}

#[test]
fn missing_fields_get_defaults_and_unknown_enums_do_not_break_load() {
    let settings: AppSettings =
        serde_json::from_str(r#"{"easing_mode":"FutureCurve","step_size_px":9999}"#).unwrap();
    assert_eq!(settings.easing_mode, EasingMode::QuinticOut);
    assert_eq!(settings.step_size_px, 9999.0);
    let mut sanitized = settings;
    sanitized.sanitize();
    assert_eq!(sanitized.step_size_px, 500.0);
    assert_eq!(sanitized.settings_schema_version, 3);
}

#[test]
fn process_keys_are_canonical_and_alias_tolerant() {
    assert_eq!(canonical_process_key("Chrome.EXE"), "chrome");
    assert_eq!(
        canonical_process_key(r"C:\Program Files\Google\Chrome\Application\chrome.exe"),
        "chrome"
    );
    let mut settings = AppSettings::default();
    settings.set_app_profile("MSEDGE.EXE", "focus");
    assert_eq!(settings.app_profile_entry("msedge"), Some("focus"));
    assert_eq!(settings.app_profile_entry("MicrosoftEdge.exe"), None);
    settings.set_app_profile("msedge", PROFILE_DISABLED);
    assert_eq!(settings.app_profiles.len(), 1);
    assert_eq!(
        settings.app_profiles.get("msedge").map(String::as_str),
        Some(PROFILE_DISABLED)
    );
    settings.remove_app_profile("MSEDGE.EXE");
    assert!(settings.app_profile_entry("msedge").is_none());
}

#[test]
fn motion_mode_derivation_matches_frontend() {
    let mut settings = AppSettings::default();
    // Built-in default is the Physics engine.
    assert_eq!(settings.motion_mode(), MotionMode::Physics);
    settings.motion_options.physics = false;
    assert_eq!(settings.motion_mode(), MotionMode::Legacy);
    settings.easing_mode = EasingMode::Pulse;
    assert_eq!(settings.motion_mode(), MotionMode::Pulse);
    settings.animation_easing = false;
    assert_eq!(settings.motion_mode(), MotionMode::Legacy);
    settings.animation_easing = true;
    settings.motion_options.physics = true;
    assert_eq!(settings.motion_mode(), MotionMode::Physics);
    settings.motion_options.adaptive = true;
    assert_eq!(settings.motion_mode(), MotionMode::Adaptive);
    settings.suspend_v3_motion = true;
    assert!(!settings.v3_native_active());
}

#[test]
fn single_default_style_is_the_smooth_physics_profile() {
    let s = AppSettings::default();
    assert_eq!(s.style_default_version, CURRENT_STYLE_VERSION);
    assert_eq!(
        (
            s.step_size_px,
            s.animation_time_ms,
            s.max_velocity,
            s.acceleration_max,
            s.tail_to_head_ratio,
        ),
        (120.0, 400.0, 20.0, 2.5, 5.0)
    );
    assert_eq!(s.easing_mode, EasingMode::QuinticOut);
    assert_eq!(s.motion_options.precision, Precision::Unit);
    assert!(s.motion_options.physics);
    assert!(!s.motion_options.adaptive);
    assert!(s.motion_options.flick_momentum);
    assert!(s.animation_easing);
    assert!(s.horizontal_smoothness);
    assert!(s.compositor_pacing);
    assert_eq!(s.wheel_output_mode, WheelOutputMode::SmoothPulses);
    // Physics + Fine output is the V3-native path.
    assert_eq!(s.motion_mode(), MotionMode::Physics);
    assert!(s.v3_native_active());
    // No built-in per-app bindings: WeChat uses the Physics default too.
    assert!(s.app_profiles.is_empty());
}

/// Stock style-v4 Physics config (144/260/20/4) used to exercise the v5
/// Apple-style migration and the historical v3 WeChat revert.
fn stock_v4_config() -> AppSettings {
    let mut s = AppSettings::default();
    s.style_default_version = 4;
    s.step_size_px = 144.0;
    s.animation_time_ms = 260.0;
    s.max_velocity = 20.0;
    s.acceleration_max = 4.0;
    s.tail_to_head_ratio = 5.0;
    s.animation_time_enabled = true;
    s.animation_easing = true;
    s.easing_mode = EasingMode::QuinticOut;
    s.horizontal_smoothness = true;
    s.compositor_pacing = true;
    s.wheel_output_mode = WheelOutputMode::SmoothPulses;
    s.engine_timing = EngineTiming::Windows;
    s.suspend_v3_motion = false;
    s.motion_options = MotionOptions {
        precision: Precision::Unit,
        physics: true,
        ..MotionOptions::default()
    };
    s
}

fn old_config_with_style(params: [f64; 4], easing: &str) -> AppSettings {
    let mut raw = serde_json::to_value(AppSettings::default()).unwrap();
    raw.as_object_mut().unwrap().remove("style_default_version");
    raw["step_size_px"] = params[0].into();
    raw["animation_time_ms"] = params[1].into();
    raw["max_velocity"] = params[2].into();
    raw["acceleration_max"] = params[3].into();
    raw["easing_mode"] = easing.into();
    raw["motion_options"]["precision"] = "unit".into();
    raw["motion_options"]["physics"] = true.into();
    raw["horizontal_smoothness"] = false.into();
    raw["compositor_pacing"] = false.into();
    raw["suspend_v3_motion"] = true.into();
    raw["shift_wheel_behavior"] = "ConvertToHorizontal".into();
    raw["excluded_apps"] = serde_json::json!(["game.exe"]);
    // Old configs had no app bindings yet.
    raw["app_profiles"] = serde_json::json!({});
    serde_json::from_value(raw).unwrap()
}

#[test]
fn removed_preset_configs_migrate_once_to_default_style() {
    for (preset, params) in REMOVED_PRESETS {
        let mut s = old_config_with_style(*params, "Pulse");
        assert_eq!(s.style_default_version, 0);
        let migration = s.migrate_default_style();
        assert!(migration.changed, "{preset}");
        assert_eq!(migration.replaced_preset, Some(*preset), "{preset}");
        assert!(!migration.upgraded_previous_default, "{preset}");
        assert!(!migration.removed_passthrough_apps, "{preset}");
        assert_eq!(s.style_default_version, CURRENT_STYLE_VERSION);
        assert_eq!(
            (
                s.step_size_px,
                s.animation_time_ms,
                s.max_velocity,
                s.acceleration_max,
                s.tail_to_head_ratio,
            ),
            (120.0, 400.0, 20.0, 2.5, 5.0),
            "{preset}"
        );
        assert_eq!(s.easing_mode, EasingMode::QuinticOut, "{preset}");
        assert_eq!(s.motion_options.precision, Precision::Unit, "{preset}");
        assert!(s.motion_options.physics, "{preset}");
        assert_eq!(s.motion_mode(), MotionMode::Physics, "{preset}");
        assert!(s.horizontal_smoothness, "{preset}");
        assert!(s.compositor_pacing, "{preset}");
        assert!(!s.suspend_v3_motion, "{preset}");
        assert_eq!(
            s.wheel_output_mode,
            WheelOutputMode::SmoothPulses,
            "{preset}"
        );
        // Unrelated preferences survive the migration.
        assert_eq!(
            s.shift_wheel_behavior,
            ShiftWheelBehavior::ConvertToHorizontal
        );
        assert_eq!(s.excluded_apps, vec!["game.exe".to_owned()]);
        assert!(s.app_profiles.is_empty(), "{preset}");
        // Idempotent.
        let again = s.migrate_default_style();
        assert!(!again.changed, "{preset}");
        assert_eq!(again.replaced_preset, None, "{preset}");
        assert!(!again.upgraded_previous_default, "{preset}");
        assert!(!again.removed_passthrough_apps, "{preset}");
    }
}

fn v1_default_config() -> AppSettings {
    let mut s = AppSettings::default();
    // Rewind to the first preset-free default: Legacy QuinticOut + Fine.
    s.style_default_version = 1;
    s.step_size_px = 144.0;
    s.animation_time_ms = 190.0;
    s.max_velocity = 20.0;
    s.acceleration_max = 8.0;
    s.tail_to_head_ratio = 5.0;
    s.easing_mode = EasingMode::QuinticOut;
    s.animation_easing = true;
    s.motion_options = MotionOptions {
        precision: Precision::Unit,
        ..MotionOptions::default()
    };
    s.app_profiles.clear();
    s
}

#[test]
fn v1_default_style_upgrades_to_physics_default() {
    let mut s = v1_default_config();
    assert_eq!(s.motion_mode(), MotionMode::Legacy);
    let migration = s.migrate_default_style();
    assert!(migration.changed);
    assert_eq!(migration.replaced_preset, None);
    assert!(migration.upgraded_previous_default);
    assert!(!migration.removed_passthrough_apps);
    assert_eq!(s.style_default_version, CURRENT_STYLE_VERSION);
    assert_eq!(
        (
            s.step_size_px,
            s.animation_time_ms,
            s.max_velocity,
            s.acceleration_max,
            s.tail_to_head_ratio,
        ),
        (120.0, 400.0, 20.0, 2.5, 5.0)
    );
    assert_eq!(s.easing_mode, EasingMode::QuinticOut);
    assert_eq!(s.motion_options.precision, Precision::Unit);
    assert!(s.motion_options.physics);
    assert_eq!(s.motion_mode(), MotionMode::Physics);
    assert!(s.app_profiles.is_empty());
    // Idempotent.
    assert!(!s.migrate_default_style().changed);
}

#[test]
fn v1_default_with_manual_engine_toggles_still_upgrades() {
    // The user may have tried Physics / flick / cadence in Advanced while
    // keeping the old T=190, am=8 tuning; that is still the v1 default.
    let mut s = v1_default_config();
    s.motion_options.physics = true;
    s.motion_options.flick_momentum = true;
    s.motion_options.detent_cadence = true;
    s.motion_options.cancel_on_reversal = true;
    let migration = s.migrate_default_style();
    assert!(migration.changed);
    assert!(migration.upgraded_previous_default);
    assert_eq!(s.animation_time_ms, 400.0);
    assert_eq!(s.acceleration_max, 2.5);
    assert!(s.motion_options.physics);
    assert!(s.motion_options.flick_momentum);
    assert!(!s.motion_options.detent_cadence);
    assert!(!s.motion_options.cancel_on_reversal);
    assert_eq!(s.motion_mode(), MotionMode::Physics);
}

#[test]
fn custom_v1_style_is_kept_on_upgrade() {
    let mut s = v1_default_config();
    s.animation_time_ms = 230.0;
    let migration = s.migrate_default_style();
    assert!(migration.changed);
    assert!(!migration.upgraded_previous_default);
    assert!(!migration.removed_passthrough_apps);
    assert_eq!(s.style_default_version, CURRENT_STYLE_VERSION);
    assert_eq!(s.animation_time_ms, 230.0);
    assert_eq!(s.acceleration_max, 8.0);
    assert!(!s.motion_options.physics);
    assert_eq!(s.motion_mode(), MotionMode::Legacy);
    assert!(s.app_profiles.is_empty());
}

#[test]
fn custom_style_config_is_kept_by_migration() {
    let mut s = old_config_with_style([111.0, 333.0, 7.0, 3.0], "ExponentialOut");
    let before = (
        s.step_size_px,
        s.animation_time_ms,
        s.max_velocity,
        s.acceleration_max,
        s.easing_mode,
        s.animation_easing,
        s.horizontal_smoothness,
        s.compositor_pacing,
    );
    let migration = s.migrate_default_style();
    assert!(migration.changed);
    assert_eq!(migration.replaced_preset, None);
    assert!(!migration.upgraded_previous_default);
    assert!(!migration.removed_passthrough_apps);
    assert_eq!(s.style_default_version, CURRENT_STYLE_VERSION);
    assert_eq!(
        (
            s.step_size_px,
            s.animation_time_ms,
            s.max_velocity,
            s.acceleration_max,
            s.easing_mode,
            s.animation_easing,
            s.horizontal_smoothness,
            s.compositor_pacing,
        ),
        before
    );
    assert!(s.app_profiles.is_empty());
    assert!(!s.migrate_default_style().changed);
}

#[test]
fn v4_stock_physics_default_migrates_to_apple_style() {
    let mut s = stock_v4_config();
    let migration = s.migrate_default_style();
    assert!(migration.changed);
    assert_eq!(migration.replaced_preset, None);
    assert!(!migration.upgraded_previous_default);
    assert!(migration.upgraded_apple_default);
    assert!(!migration.removed_passthrough_apps);
    assert_eq!(s.style_default_version, CURRENT_STYLE_VERSION);
    assert_eq!(
        (
            s.step_size_px,
            s.animation_time_ms,
            s.max_velocity,
            s.acceleration_max,
            s.tail_to_head_ratio,
        ),
        (120.0, 400.0, 20.0, 2.5, 5.0)
    );
    assert!(s.motion_options.flick_momentum);
    assert_eq!(s.motion_mode(), MotionMode::Physics);
    // Custom v4 values are not overwritten, only the marker advances.
    let mut custom = stock_v4_config();
    custom.animation_time_ms = 300.0;
    let migration = custom.migrate_default_style();
    assert!(migration.changed);
    assert!(!migration.upgraded_apple_default);
    assert_eq!(custom.style_default_version, CURRENT_STYLE_VERSION);
    assert_eq!(custom.animation_time_ms, 300.0);
    assert_eq!(custom.acceleration_max, 4.0);
}

fn stock_v5_config() -> AppSettings {
    let mut s = stock_v4_config();
    s.style_default_version = 5;
    s.step_size_px = 144.0;
    s.animation_time_ms = 500.0;
    s.max_velocity = 15.0;
    s.acceleration_max = 1.5;
    s.motion_options.flick_momentum = false;
    s
}

#[test]
fn v5_apple_default_migrates_to_refined_style() {
    let mut s = stock_v5_config();
    let migration = s.migrate_default_style();
    assert!(migration.changed);
    assert!(!migration.upgraded_apple_default);
    assert!(migration.upgraded_v5_default);
    assert_eq!(s.style_default_version, CURRENT_STYLE_VERSION);
    assert_eq!(
        (
            s.step_size_px,
            s.animation_time_ms,
            s.max_velocity,
            s.acceleration_max,
        ),
        (120.0, 400.0, 20.0, 2.5)
    );
    assert!(s.motion_options.flick_momentum);
    // Custom v5 values keep their tuning.
    let mut custom = stock_v5_config();
    custom.animation_time_ms = 450.0;
    let migration = custom.migrate_default_style();
    assert!(!migration.upgraded_v5_default);
    assert_eq!(custom.style_default_version, CURRENT_STYLE_VERSION);
    assert_eq!(custom.animation_time_ms, 450.0);
}

#[test]
fn v3_wechat_passthrough_is_reverted_to_physics() {
    // v3 (short-lived) added a default weixin -> Disabled binding. Native
    // WeChat scroll did not fix the 公众号 list and felt worse than Physics
    // elsewhere, so v4 removes that default binding again.
    let mut s = stock_v4_config();
    s.style_default_version = 3;
    s.app_profiles
        .insert("weixin".to_owned(), PROFILE_DISABLED.to_owned());
    let migration = s.migrate_default_style();
    assert!(migration.changed);
    assert_eq!(migration.replaced_preset, None);
    assert!(!migration.upgraded_previous_default);
    assert!(migration.upgraded_apple_default);
    assert!(migration.removed_passthrough_apps);
    assert_eq!(s.style_default_version, CURRENT_STYLE_VERSION);
    // Feel stays on Physics 144/260/20/4.
    assert_eq!(s.animation_time_ms, 400.0);
    assert_eq!(s.acceleration_max, 2.5);
    assert!(s.motion_options.physics);
    // The default pass-through binding is gone; WeChat uses Physics again.
    assert!(s.app_profile_entry("weixin").is_none());
    assert!(s.app_profiles.is_empty());
    // Idempotent.
    let again = s.migrate_default_style();
    assert!(!again.changed);
    assert!(!again.removed_passthrough_apps);
}

#[test]
fn v3_custom_wechat_profile_is_kept() {
    let mut s = stock_v4_config();
    s.style_default_version = 3;
    s.app_profiles
        .insert("Weixin.exe".to_owned(), "game".to_owned());
    let migration = s.migrate_default_style();
    assert!(migration.changed);
    assert!(!migration.removed_passthrough_apps);
    assert_eq!(s.app_profile_entry("weixin"), Some("game"));
    assert_eq!(s.app_profiles.len(), 1);
}

#[test]
fn v3_disabled_binding_under_alias_key_is_also_removed() {
    let mut s = stock_v4_config();
    s.style_default_version = 3;
    s.app_profiles
        .insert("Weixin.EXE".to_owned(), PROFILE_DISABLED.to_owned());
    let migration = s.migrate_default_style();
    assert!(migration.removed_passthrough_apps);
    assert!(migration.upgraded_apple_default);
    assert!(s.app_profiles.is_empty());
}

#[test]
fn v3_custom_style_keeps_wechat_disabled_binding() {
    // The v4 revert only removes the built-in `weixin -> Disabled` binding
    // when the feel is still the stock v3 default. Any custom style keeps
    // the binding (it may be a deliberate user opt-out).
    #[allow(clippy::type_complexity)]
    let mutations: Vec<(&str, Box<dyn Fn(&mut AppSettings)>)> = vec![
        ("step_size_px", Box::new(|s| s.step_size_px = 200.0)),
        (
            "animation_time_ms",
            Box::new(|s| s.animation_time_ms = 230.0),
        ),
        ("max_velocity", Box::new(|s| s.max_velocity = 25.0)),
        ("acceleration_max", Box::new(|s| s.acceleration_max = 6.0)),
        (
            "easing_mode",
            Box::new(|s| s.easing_mode = EasingMode::Linear),
        ),
        ("animation_easing", Box::new(|s| s.animation_easing = false)),
        (
            "precision",
            Box::new(|s| s.motion_options.precision = Precision::Twelve),
        ),
        ("physics", Box::new(|s| s.motion_options.physics = false)),
        ("adaptive", Box::new(|s| s.motion_options.adaptive = true)),
        (
            "flick_momentum",
            Box::new(|s| s.motion_options.flick_momentum = true),
        ),
        (
            "detent_cadence",
            Box::new(|s| s.motion_options.detent_cadence = true),
        ),
        (
            "cancel_on_reversal",
            Box::new(|s| s.motion_options.cancel_on_reversal = true),
        ),
        (
            "horizontal_smoothness",
            Box::new(|s| s.horizontal_smoothness = false),
        ),
        (
            "compositor_pacing",
            Box::new(|s| s.compositor_pacing = false),
        ),
        (
            "animation_time_enabled",
            Box::new(|s| s.animation_time_enabled = false),
        ),
        (
            "engine_timing",
            Box::new(|s| s.engine_timing = EngineTiming::Legacy),
        ),
        (
            "suspend_v3_motion",
            Box::new(|s| s.suspend_v3_motion = true),
        ),
        (
            "wheel_output_mode",
            Box::new(|s| s.wheel_output_mode = WheelOutputMode::Raw),
        ),
    ];
    for (name, mutate) in mutations {
        let mut s = stock_v4_config();
        s.style_default_version = 3;
        s.app_profiles
            .insert("weixin".to_owned(), PROFILE_DISABLED.to_owned());
        mutate(&mut s);
        let migration = s.migrate_default_style();
        assert!(migration.changed, "{name}");
        assert!(!migration.removed_passthrough_apps, "{name}");
        assert_eq!(s.style_default_version, CURRENT_STYLE_VERSION, "{name}");
        assert_eq!(
            s.app_profile_entry("weixin"),
            Some(PROFILE_DISABLED),
            "{name}"
        );
    }
}

#[test]
fn v3_custom_style_keeps_alias_wechat_disabled_binding() {
    let mut s = stock_v4_config();
    s.style_default_version = 3;
    s.animation_time_ms = 230.0;
    s.app_profiles
        .insert("Weixin.EXE".to_owned(), PROFILE_DISABLED.to_owned());
    let migration = s.migrate_default_style();
    assert!(!migration.removed_passthrough_apps);
    assert_eq!(s.app_profile_entry("weixin"), Some(PROFILE_DISABLED));
    assert_eq!(s.animation_time_ms, 230.0);
}

#[test]
fn sanitize_prunes_unknown_profile_references() {
    fn profile(id: &str) -> ScrollProfile {
        let mut p = ScrollProfile::default();
        p.id = id.into();
        p.name = id.into();
        p
    }
    let mut s = AppSettings::default();
    s.profiles = vec![profile("p_app"), profile("p_mon")];
    s.app_profiles
        .insert("Chrome.exe".to_owned(), "p_app".to_owned());
    s.app_profiles
        .insert("edge".to_owned(), "deleted".to_owned());
    s.app_profiles
        .insert("weixin".to_owned(), PROFILE_DISABLED.to_owned());
    s.monitor_profiles.push(MonitorProfile {
        device_name: r"\\.\DISPLAY1".into(),
        friendly_name: "Primary".into(),
        profile_id: "p_mon".into(),

        ..Default::default()
    });
    s.monitor_profiles.push(MonitorProfile {
        device_name: r"\\.\DISPLAY2".into(),
        friendly_name: "Second".into(),
        profile_id: "deleted".into(),

        ..Default::default()
    });
    s.monitor_profiles.push(MonitorProfile {
        device_name: r"\\.\DISPLAY3".into(),
        friendly_name: "Third".into(),
        profile_id: PROFILE_DISABLED.into(),

        ..Default::default()
    });
    s.app_monitor_profiles.push(AppMonitorProfile {
        process_name: "Firefox.exe".into(),
        device_name: r"\\.\DISPLAY1".into(),
        friendly_name: "Primary".into(),
        profile_id: "p_app".into(),

        ..Default::default()
    });
    s.app_monitor_profiles.push(AppMonitorProfile {
        process_name: "Firefox.exe".into(),
        device_name: r"\\.\DISPLAY2".into(),
        friendly_name: "Second".into(),
        profile_id: "deleted".into(),

        ..Default::default()
    });
    s.app_monitor_profiles.push(AppMonitorProfile {
        process_name: "Chrome.exe".into(),
        device_name: r"\\.\DISPLAY1".into(),
        friendly_name: "Primary".into(),
        profile_id: PROFILE_DISABLED.into(),

        ..Default::default()
    });
    s.sanitize();

    assert_eq!(
        s.app_profiles.get("chrome").map(String::as_str),
        Some("p_app")
    );
    assert_eq!(
        s.app_profiles.get("weixin").map(String::as_str),
        Some(PROFILE_DISABLED)
    );
    assert!(!s.app_profiles.contains_key("edge"));
    assert_eq!(s.app_profiles.len(), 2);

    assert_eq!(
        s.monitor_profiles
            .iter()
            .map(|m| m.device_name.as_str())
            .collect::<Vec<_>>(),
        vec![r"\\.\DISPLAY1", r"\\.\DISPLAY3"]
    );
    assert_eq!(s.monitor_profiles[0].profile_id, "p_mon");
    assert_eq!(s.monitor_profiles[1].profile_id, PROFILE_DISABLED);

    assert_eq!(s.app_monitor_profiles.len(), 2);
    assert!(s
        .app_monitor_profiles
        .iter()
        .any(|b| b.process_name == "firefox" && b.profile_id == "p_app"));
    assert!(s
        .app_monitor_profiles
        .iter()
        .any(|b| { b.process_name == "chrome" && b.profile_id == PROFILE_DISABLED }));

    // Unknown references are pruned even when the profile list is empty;
    // the disabled sentinel is always kept.
    let mut empty = AppSettings::default();
    empty
        .app_profiles
        .insert("chrome".to_owned(), "deleted".to_owned());
    empty
        .app_profiles
        .insert("weixin".to_owned(), PROFILE_DISABLED.to_owned());
    empty.monitor_profiles.push(MonitorProfile {
        device_name: r"\\.\DISPLAY1".into(),
        friendly_name: "Primary".into(),
        profile_id: "deleted".into(),

        ..Default::default()
    });
    empty.monitor_profiles.push(MonitorProfile {
        device_name: r"\\.\DISPLAY2".into(),
        friendly_name: "Second".into(),
        profile_id: PROFILE_DISABLED.into(),

        ..Default::default()
    });
    empty.app_monitor_profiles.push(AppMonitorProfile {
        process_name: "chrome.exe".into(),
        device_name: r"\\.\DISPLAY1".into(),
        friendly_name: "Primary".into(),
        profile_id: "deleted".into(),

        ..Default::default()
    });
    empty.app_monitor_profiles.push(AppMonitorProfile {
        process_name: "chrome.exe".into(),
        device_name: r"\\.\DISPLAY2".into(),
        friendly_name: "Second".into(),
        profile_id: PROFILE_DISABLED.into(),

        ..Default::default()
    });
    empty.sanitize();
    assert_eq!(empty.app_profiles.len(), 1);
    assert_eq!(
        empty.app_profiles.get("weixin").map(String::as_str),
        Some(PROFILE_DISABLED)
    );
    assert_eq!(empty.monitor_profiles.len(), 1);
    assert_eq!(empty.monitor_profiles[0].profile_id, PROFILE_DISABLED);
    assert_eq!(empty.app_monitor_profiles.len(), 1);
    assert_eq!(empty.app_monitor_profiles[0].profile_id, PROFILE_DISABLED);
}

#[test]
fn remove_app_monitor_profile_is_case_insensitive() {
    let mut s = AppSettings::default();
    s.app_monitor_profiles.push(AppMonitorProfile {
        process_name: "Weixin.EXE".into(),
        device_name: r"\\.\DISPLAY1".into(),
        friendly_name: "Primary".into(),
        profile_id: "p1".into(),

        ..Default::default()
    });
    s.app_monitor_profiles.push(AppMonitorProfile {
        process_name: "weixin.exe".into(),
        device_name: r"\\.\DISPLAY2".into(),
        friendly_name: "Second".into(),
        profile_id: "p1".into(),

        ..Default::default()
    });
    s.remove_app_monitor_profile("weixin", r"\\.\display1");
    assert_eq!(s.app_monitor_profiles.len(), 1);
    assert_eq!(s.app_monitor_profiles[0].device_name, r"\\.\DISPLAY2");

    // A different process on the same monitor is not removed.
    s.app_monitor_profiles.push(AppMonitorProfile {
        process_name: "Chrome.EXE".into(),
        device_name: r"\\.\DISPLAY1".into(),
        friendly_name: "Primary".into(),
        profile_id: "p1".into(),

        ..Default::default()
    });
    s.remove_app_monitor_profile("CHROME.EXE", r"\\.\display1");
    assert_eq!(s.app_monitor_profiles.len(), 1);
    assert_eq!(s.app_monitor_profiles[0].process_name, "weixin.exe");
}

#[test]
fn apply_default_style_restores_the_built_in_feel() {
    let mut s = old_config_with_style([100.0, 500.0, 15.0, 6.0], "Pulse");
    s.apply_default_style();
    let d = AppSettings::default();
    assert_eq!(s.step_size_px, d.step_size_px);
    assert_eq!(s.animation_time_ms, d.animation_time_ms);
    assert_eq!(s.max_velocity, d.max_velocity);
    assert_eq!(s.acceleration_max, d.acceleration_max);
    assert_eq!(s.tail_to_head_ratio, d.tail_to_head_ratio);
    assert_eq!(s.easing_mode, d.easing_mode);
    assert_eq!(s.motion_options, d.motion_options);
    assert_eq!(s.horizontal_smoothness, d.horizontal_smoothness);
    assert_eq!(s.compositor_pacing, d.compositor_pacing);
    assert_eq!(s.wheel_output_mode, d.wheel_output_mode);
    assert_eq!(s.style_default_version, CURRENT_STYLE_VERSION);
    // Still a user preference.
    assert_eq!(
        s.shift_wheel_behavior,
        ShiftWheelBehavior::ConvertToHorizontal
    );
}

#[test]
fn hotkey_roundtrip() {
    let parsed = parse_hotkey("Ctrl+Alt+S").unwrap();
    assert!(parsed.ctrl);
    assert!(parsed.alt);
    assert_eq!(parsed.vk, 'S' as u32);
    assert_eq!(parsed.to_accelerator(), "Ctrl+Alt+S");
    assert_eq!(parse_hotkey("Ctrl+Shift+F12").unwrap().vk, 0x7B);
    assert_eq!(
        parse_hotkey("Ctrl+Shift+F12").unwrap().to_accelerator(),
        "Ctrl+Shift+F12"
    );
    assert!(parse_hotkey("Ctrl+").is_none());
    assert!(parse_hotkey("Alt+A+B").is_none());
}

#[test]
fn hotkey_requires_modifier_except_function_keys() {
    // Bare keys would swallow that key system-wide, so reject them; bare
    // function keys remain allowed (matching the UI recorder), except F12:
    // Windows reserves bare F12 and Shift+F12, so those need Ctrl/Alt/Win.
    assert!(parse_hotkey("S").is_none());
    assert!(parse_hotkey("1").is_none());
    assert!(parse_hotkey("Space").is_none());
    assert!(parse_hotkey("Tab").is_none());
    assert!(parse_hotkey("F11").is_some());
    assert_eq!(parse_hotkey("F11").unwrap().to_accelerator(), "F11");
    assert!(parse_hotkey("F24").is_some());
    assert!(parse_hotkey("Ctrl+S").is_some());
    assert!(parse_hotkey("Shift+Space").is_some());
    assert!(parse_hotkey("Win+F12").is_some());
    assert!(parse_hotkey("Ctrl+Alt").is_none());
}

#[test]
fn hotkey_parser_rejects_reserved_f12_without_strong_modifier() {
    // Windows reserves bare F12 (debugger) and Shift+F12; `RegisterHotKey`
    // cannot register them, so the parser must reject them without Ctrl, Alt
    // or Win while keeping the other function keys and the F12 chords valid.
    for bad in [
        "F12",
        "f12",
        "  F12  ",
        "Shift+F12",
        "shift+f12",
        "Shift + F12",
    ] {
        assert!(
            parse_hotkey(bad).is_none(),
            "should reject reserved {bad:?}"
        );
    }
    for (input, canonical) in [
        ("F1", "F1"),
        ("F11", "F11"),
        ("F13", "F13"),
        ("F24", "F24"),
        ("Ctrl+F12", "Ctrl+F12"),
        ("Alt+F12", "Alt+F12"),
        ("Win+F12", "Win+F12"),
        ("Ctrl+Shift+F12", "Ctrl+Shift+F12"),
        ("Ctrl+Alt+Win+Shift+F12", "Ctrl+Alt+Shift+Win+F12"),
    ] {
        let parsed = parse_hotkey(input).unwrap_or_else(|| panic!("should accept {input:?}"));
        assert_eq!(parsed.to_accelerator(), canonical, "input {input:?}");
    }
    // Persisted reserved values are repaired to the default accelerator so
    // the platform never receives an unregistrable chord.
    for bad in ["F12", "Shift+F12"] {
        let mut s = AppSettings::default();
        s.hotkey_accelerator = bad.to_owned();
        s.sanitize();
        assert_eq!(
            s.hotkey_accelerator, DEFAULT_HOTKEY_ACCELERATOR,
            "input {bad:?}"
        );
    }
}

/// Reference implementation of the old list matching: canonicalise both the
/// lookup name and every entry, then compare. The allocation-free matchers
/// must agree with this for every input.
fn reference_list_match(list: &[String], process_name: &str) -> bool {
    let wanted = canonical_process_key(process_name);
    list.iter()
        .any(|item| canonical_process_key(item) == wanted)
}

#[test]
fn canonical_process_key_ref_matches_owned_canonical_key() {
    // The original owned implementation: lowercase, then strip one `.exe`.
    fn original(name: &str) -> String {
        let trimmed = name.trim().trim_matches('"');
        let base = trimmed
            .rsplit(['\\', '/'])
            .next()
            .unwrap_or(trimmed)
            .to_ascii_lowercase();
        base.strip_suffix(".exe").unwrap_or(&base).to_owned()
    }
    let cases = [
        "Chrome.EXE",
        "chrome",
        r"C:\Program Files\Google\Chrome\Application\chrome.exe",
        "FOO.EXE.EXE",
        "foo.exe",
        ".exe",
        "",
        "  \"quoted.exe\"  ",
        "\"  quoted.exe  \"",
        "游戏.exe",
        "游戏.EXE",
        "x.EXE.bak",
        "a/b/Weixin.exe",
        "  spaced  ",
        "*",
        "*.exe",
        "C:\\tools\\*.EXE",
    ];
    for name in cases {
        assert_eq!(
            super::canonical_process_key_ref(name).to_ascii_lowercase(),
            canonical_process_key(name),
            "{name:?}"
        );
        assert_eq!(canonical_process_key(name), original(name), "{name:?}");
    }
    // The borrowed form strips one trailing `.exe` in any case and keeps the
    // original case otherwise.
    assert_eq!(
        super::canonical_process_key_ref("  \"Chrome.EXE\"  "),
        "Chrome"
    );
    assert_eq!(super::canonical_process_key_ref("FOO.exe.EXE"), "FOO.exe");
}

#[test]
fn process_list_matchers_match_canonical_key_semantics() {
    let lists: [&[&str]; 4] = [
        &["Chrome.EXE", "weixin", "游戏", "*.exe"],
        &["foo", "BAR.exe", r"C:\Games\Dota2.exe", ".exe"],
        &["  spaced.exe  ", "\"quoted.exe\"", "x.exe.exe", "*"],
        &["A/B/C.exe", "foo.exe.exe", "FOO.EXE.EXE", "bar"],
    ];
    let probes = [
        "chrome",
        "Chrome.exe",
        "CHROME.EXE",
        r"C:\Program Files\Google\Chrome\Application\chrome.exe",
        r"D:/Apps/Chrome.exe",
        "weixin",
        "Weixin.EXE",
        "游戏",
        "游戏.exe",
        "*.exe",
        "*",
        "foo",
        "foo.exe",
        "FOO",
        "bar",
        "bar.exe",
        "BAR.EXE",
        r"D:\Games\Dota2.exe",
        "dota2",
        "  spaced.exe  ",
        "spaced",
        "\"quoted.exe\"",
        "quoted",
        "x.exe.exe",
        "x.exe",
        r"\\?\C:\A\B\C.exe",
        "a/b/c",
        "foo.exe.exe",
        "FOO.EXE.EXE",
        "",
        "   ",
        ".exe",
        ".EXE",
        "  \"Chrome.exe\"  ",
        "\"  chrome.exe  \"",
        "chrome.exe.bak",
        "chrom",
        "chrome.",
    ];
    for list in lists {
        let owned: Vec<String> = list.iter().map(|s| (*s).to_owned()).collect();
        let mut s = AppSettings::default();
        s.excluded_apps = owned.clone();
        s.discrete_wheel_apps = owned.clone();
        s.vertical_to_horizontal_apps = owned.clone();
        s.game_mode_known_apps = owned.clone();
        s.game_mode_enabled = true;
        for probe in probes {
            let want = reference_list_match(&owned, probe);
            assert_eq!(
                s.is_excluded(probe),
                want,
                "is_excluded({probe:?}) list={list:?}"
            );
            assert_eq!(
                s.is_discrete_wheel_app(probe),
                want,
                "is_discrete_wheel_app({probe:?}) list={list:?}"
            );
            assert_eq!(
                s.converts_vertical_to_horizontal(probe),
                want,
                "converts_vertical_to_horizontal({probe:?}) list={list:?}"
            );
            assert_eq!(s.is_game(probe), want, "is_game({probe:?}) list={list:?}");
        }
    }
}

#[test]
fn process_list_matchers_accept_aliases_in_both_directions() {
    // Non-canonical list entries, canonical lookup names.
    let mut s = AppSettings::default();
    s.excluded_apps = vec![
        "Chrome.EXE".into(),
        r"C:\Program Files\Game\Dota2.exe".into(),
    ];
    assert!(s.is_excluded("chrome"));
    assert!(s.is_excluded("CHROME.EXE"));
    assert!(s.is_excluded(r"D:\Other\Chrome.exe"));
    assert!(!s.is_excluded("chromium"));

    s.excluded_apps = vec!["chrome".into(), "dota2".into()];
    // Canonical list entries, non-canonical lookup names.
    assert!(s.is_excluded("Chrome.EXE"));
    assert!(s.is_excluded(r"C:\Games\Dota2.exe"));
    assert!(!s.is_excluded("dota"));

    s.excluded_apps = vec!["Weixin.EXE".into()];
    assert!(s.is_excluded("weixin"));
    assert!(!s.is_excluded("wechat"));
}

#[test]
fn game_mode_gate_and_list_forms() {
    let mut s = AppSettings::default();
    s.game_mode_known_apps = vec!["cs2.exe".into(), "LeagueOfLegends.exe".into()];
    // Disabled game mode never matches, even for a known game.
    s.game_mode_enabled = false;
    assert!(!s.is_game("cs2.exe"));
    s.game_mode_enabled = true;
    assert!(s.is_game("cs2"));
    assert!(s.is_game("CS2.EXE"));
    assert!(s.is_game(r"D:\Steam\cs2.exe"));
    assert!(s.is_game("leagueoflegends"));
    assert!(!s.is_game("csgo"));
    assert!(!s.is_game(""));
}

#[test]
fn process_list_matching_edges_and_literal_wildcards() {
    let mut s = AppSettings::default();
    // One trailing `.exe` is stripped, so `x.exe.exe` canonicalises to `x.exe`.
    s.discrete_wheel_apps = vec![".exe".into(), "x.exe.exe".into(), "  spaced.exe  ".into()];
    assert!(s.is_discrete_wheel_app(""));
    assert!(s.is_discrete_wheel_app("   "));
    assert!(s.is_discrete_wheel_app(".exe"));
    assert!(s.is_discrete_wheel_app("x.exe.exe"));
    assert!(!s.is_discrete_wheel_app("x.exe"));
    assert!(!s.is_discrete_wheel_app("x"));
    assert!(s.is_discrete_wheel_app("  spaced.exe  "));
    assert!(s.is_discrete_wheel_app("SPACED"));

    // Wildcards are literal canonical keys; there is no globbing.
    s.excluded_apps = vec!["*.exe".into()];
    assert!(!s.is_excluded("chrome.exe"));
    assert!(s.is_excluded("*.exe"));
    assert!(s.is_excluded("*"));
    assert!(s.is_excluded(r"C:\tools\*.EXE"));
}

#[test]
fn legacy_touchpad_acceleration_key_is_dropped_on_sanitize() {
    // v1.41 configs carried touchpad_acceleration_factor; the 2.0.0 UI/engine
    // have no consumer. Loading tolerates it (goes to `extra`), sanitize drops
    // it while still preserving genuinely unknown/future fields.
    let mut s: AppSettings =
        serde_json::from_str(r#"{"touchpad_acceleration_factor": 2.5, "some_future_field": true}"#)
            .unwrap();
    assert!(s.extra.contains_key("touchpad_acceleration_factor"));
    assert!(s.extra.contains_key("some_future_field"));
    s.sanitize();
    assert!(!s.extra.contains_key("touchpad_acceleration_factor"));
    assert!(s.extra.contains_key("some_future_field"));
    let out = serde_json::to_string(&s).unwrap();
    assert!(!out.contains("touchpad_acceleration_factor"), "{out}");
    assert!(out.contains("some_future_field"), "{out}");
}

#[test]
fn nested_unknown_fields_roundtrip_and_survive_sanitize() {
    // S-1: every nested settings object keeps unknown fields, not just the
    // top-level `AppSettings.extra` map.
    let sample = r#"{
      "future_top": 10,
      "motion_options": {"precision":"unit","future_motion_field":9},
      "modifier_passthrough": {"ctrl":true,"alt":false,"clear_inertia_on_press":true,"future_passthrough_field":13},
      "profiles": [{
        "id":"p","name":"P","step_size_px":200,
        "future_profile_field":7,
        "motion_options":{"precision":"legacy","future_profile_motion_field":14}
      }],
      "device_profiles": [{"device_key":"vid_1","future_dev_field":8}],
      "monitor_profiles": [{"device_name":"\\\\.\\DISPLAY1","profile_id":"p","future_mon_field":11}],
      "app_monitor_profiles": [{"process_name":"chrome","device_name":"\\\\.\\DISPLAY1","profile_id":"p","future_appmon_field":12}]
    }"#;
    let mut s: AppSettings = serde_json::from_str(sample).unwrap();
    assert_eq!(s.extra["future_top"], serde_json::json!(10));
    assert_eq!(
        s.motion_options.extra["future_motion_field"],
        serde_json::json!(9)
    );
    assert_eq!(
        s.modifier_passthrough.extra["future_passthrough_field"],
        serde_json::json!(13)
    );
    assert_eq!(
        s.profiles[0].extra["future_profile_field"],
        serde_json::json!(7)
    );
    assert_eq!(
        s.profiles[0].motion_options.extra["future_profile_motion_field"],
        serde_json::json!(14)
    );
    assert_eq!(
        s.device_profiles[0].extra["future_dev_field"],
        serde_json::json!(8)
    );
    assert_eq!(
        s.monitor_profiles[0].extra["future_mon_field"],
        serde_json::json!(11)
    );
    assert_eq!(
        s.app_monitor_profiles[0].extra["future_appmon_field"],
        serde_json::json!(12)
    );

    s.sanitize();
    // Sanitising normalises known fields but never drops nested extras.
    assert_eq!(s.device_profiles[0].device_key, "vid_1");
    assert_eq!(s.profiles[0].id, "p");
    assert_eq!(s.monitor_profiles.len(), 1);
    assert_eq!(s.app_monitor_profiles.len(), 1);
    assert_eq!(s.extra["future_top"], serde_json::json!(10));
    assert_eq!(
        s.motion_options.extra["future_motion_field"],
        serde_json::json!(9)
    );
    assert_eq!(
        s.modifier_passthrough.extra["future_passthrough_field"],
        serde_json::json!(13)
    );
    assert_eq!(
        s.profiles[0].extra["future_profile_field"],
        serde_json::json!(7)
    );
    assert_eq!(
        s.profiles[0].motion_options.extra["future_profile_motion_field"],
        serde_json::json!(14)
    );
    assert_eq!(
        s.device_profiles[0].extra["future_dev_field"],
        serde_json::json!(8)
    );
    assert_eq!(
        s.monitor_profiles[0].extra["future_mon_field"],
        serde_json::json!(11)
    );
    assert_eq!(
        s.app_monitor_profiles[0].extra["future_appmon_field"],
        serde_json::json!(12)
    );

    // Serialising writes the unknown fields back into their nested objects
    // (no synthetic `extra` key) and the result parses to the same settings.
    let value = serde_json::to_value(&s).unwrap();
    assert_eq!(value["future_top"], serde_json::json!(10));
    assert!(value.get("extra").is_none());
    assert_eq!(
        value["motion_options"]["future_motion_field"],
        serde_json::json!(9)
    );
    assert!(value["motion_options"].get("extra").is_none());
    assert_eq!(
        value["modifier_passthrough"]["future_passthrough_field"],
        serde_json::json!(13)
    );
    assert_eq!(
        value["profiles"][0]["future_profile_field"],
        serde_json::json!(7)
    );
    assert_eq!(
        value["profiles"][0]["motion_options"]["future_profile_motion_field"],
        serde_json::json!(14)
    );
    assert_eq!(
        value["profiles"][0]["step_size_px"],
        serde_json::json!(200.0)
    );
    assert_eq!(
        value["device_profiles"][0]["future_dev_field"],
        serde_json::json!(8)
    );
    assert_eq!(
        value["monitor_profiles"][0]["future_mon_field"],
        serde_json::json!(11)
    );
    assert_eq!(
        value["app_monitor_profiles"][0]["future_appmon_field"],
        serde_json::json!(12)
    );
    let again: AppSettings = serde_json::from_value(value).unwrap();
    assert_eq!(s, again);

    // Defaults have empty extras and serialise no extra keys.
    let default = AppSettings::default();
    assert!(default.extra.is_empty());
    assert!(default.motion_options.extra.is_empty());
    assert!(default.modifier_passthrough.extra.is_empty());
    assert!(ScrollProfile::default().extra.is_empty());
    assert!(ScrollProfile::default().motion_options.extra.is_empty());
    assert!(DeviceProfile::default().extra.is_empty());
    assert!(MonitorProfile::default().extra.is_empty());
    assert!(AppMonitorProfile::default().extra.is_empty());
    let value = serde_json::to_value(&default).unwrap();
    assert!(value.get("extra").is_none());
    assert!(value["motion_options"].get("extra").is_none());
    assert!(value["modifier_passthrough"].get("extra").is_none());
}

#[test]
fn migration_preserves_nested_unknown_fields() {
    // The one-time preset migration replaces `motion_options` and rewrites
    // other known fields; nested unknown fields must survive it (and be
    // written back on the migration save).
    let mut raw = serde_json::to_value(AppSettings::default()).unwrap();
    let obj = raw.as_object_mut().unwrap();
    obj.remove("style_default_version");
    raw["step_size_px"] = 100.0.into(); // mac_like preset
    raw["animation_time_ms"] = 500.0.into();
    raw["max_velocity"] = 15.0.into();
    raw["acceleration_max"] = 6.0.into();
    raw["easing_mode"] = "Pulse".into();
    raw["motion_options"]["precision"] = "legacy".into();
    raw["motion_options"]["physics"] = false.into();
    raw["motion_options"]["future_motion_field"] = 9.into();
    raw["future_top"] = 10.into();
    raw["profiles"] = serde_json::json!([
        {"id":"p","name":"P","step_size_px":180,"future_profile_field":7}
    ]);
    raw["device_profiles"] = serde_json::json!([
        {"device_key":"vid_1","future_dev_field":8}
    ]);
    raw["monitor_profiles"] = serde_json::json!([
        {"device_name":"\\\\.\\DISPLAY1","profile_id":"p","future_mon_field":11}
    ]);
    raw["app_monitor_profiles"] = serde_json::json!([
        {"process_name":"chrome","device_name":"\\\\.\\DISPLAY1","profile_id":"p","future_appmon_field":12}
    ]);
    raw["modifier_passthrough"]["future_passthrough_field"] = 13.into();

    let mut s: AppSettings = serde_json::from_value(raw).unwrap();
    assert_eq!(s.style_default_version, 0);
    let migration = s.migrate_default_style();
    assert!(migration.changed);
    assert_eq!(migration.replaced_preset, Some("mac_like"));
    assert_eq!(s.style_default_version, CURRENT_STYLE_VERSION);
    // Known feel switches were reset...
    assert_eq!(s.animation_time_ms, DEFAULT_STYLE_ANIMATION_MS);
    assert_eq!(s.acceleration_max, DEFAULT_STYLE_ACCELERATION_MAX);
    assert_eq!(s.motion_options.precision, Precision::Unit);
    assert!(s.motion_options.physics);
    // ...but every nested unknown field (including on the replaced
    // `motion_options` object) survived.
    assert_eq!(s.extra["future_top"], serde_json::json!(10));
    assert_eq!(
        s.motion_options.extra["future_motion_field"],
        serde_json::json!(9)
    );
    assert_eq!(
        s.profiles[0].extra["future_profile_field"],
        serde_json::json!(7)
    );
    assert_eq!(s.profiles[0].step_size_px, 180.0);
    assert_eq!(
        s.device_profiles[0].extra["future_dev_field"],
        serde_json::json!(8)
    );
    assert_eq!(
        s.monitor_profiles[0].extra["future_mon_field"],
        serde_json::json!(11)
    );
    assert_eq!(
        s.app_monitor_profiles[0].extra["future_appmon_field"],
        serde_json::json!(12)
    );
    assert_eq!(
        s.modifier_passthrough.extra["future_passthrough_field"],
        serde_json::json!(13)
    );
    let value = serde_json::to_value(&s).unwrap();
    assert_eq!(
        value["motion_options"]["future_motion_field"],
        serde_json::json!(9)
    );
    assert_eq!(value["future_top"], serde_json::json!(10));
    let again: AppSettings = serde_json::from_value(value).unwrap();
    assert_eq!(s, again);

    // `apply_default_style` (setup wizard / reset) also keeps `motion_options`
    // extras while resetting the known feel switches.
    s.motion_options
        .extra
        .insert("wizard_future".into(), serde_json::json!(1));
    s.apply_default_style();
    assert_eq!(
        s.motion_options.extra["wizard_future"],
        serde_json::json!(1)
    );
    assert_eq!(s.motion_options.precision, Precision::Unit);
    assert!(s.motion_options.physics);

    // v3 -> v5 migration removes the default app binding and upgrades feel;
    // nested extras on the surviving objects are untouched.
    let mut raw = serde_json::to_value(stock_v4_config()).unwrap();
    raw["style_default_version"] = 3.into();
    raw["app_profiles"] = serde_json::json!({"weixin": PROFILE_DISABLED});
    raw["motion_options"]["future_motion_field"] = 21.into();
    raw["profiles"] = serde_json::json!([{"id":"p","name":"P","future_profile_field":22}]);
    let mut s: AppSettings = serde_json::from_value(raw).unwrap();
    let migration = s.migrate_default_style();
    assert!(migration.changed);
    assert!(migration.removed_passthrough_apps);
    assert!(s.app_profiles.is_empty());
    assert_eq!(
        s.motion_options.extra["future_motion_field"],
        serde_json::json!(21)
    );
    assert_eq!(
        s.profiles[0].extra["future_profile_field"],
        serde_json::json!(22)
    );
}

#[test]
fn v0_config_with_v1_feel_is_not_upgraded() {
    // S-4: a config with no style marker (0) but the v1 default feel
    // (144/190/20/8) is not treated as the v1 default; only `previous == 1`
    // upgrades `matches_v1_default_style`. The marker is still bumped so the
    // migration runs once. This documents the accepted behaviour for a
    // hand-edited/unexpected v0 config.
    let mut raw = serde_json::to_value(AppSettings::default()).unwrap();
    raw.as_object_mut().unwrap().remove("style_default_version");
    raw["step_size_px"] = 144.0.into();
    raw["animation_time_ms"] = 190.0.into();
    raw["max_velocity"] = 20.0.into();
    raw["acceleration_max"] = 8.0.into();
    raw["motion_options"]["precision"] = "unit".into();
    raw["motion_options"]["physics"] = false.into();
    let mut s: AppSettings = serde_json::from_value(raw).unwrap();
    assert_eq!(s.style_default_version, 0);
    assert_eq!(s.motion_mode(), MotionMode::Legacy);
    let migration = s.migrate_default_style();
    assert!(migration.changed);
    assert_eq!(migration.replaced_preset, None);
    assert!(!migration.upgraded_previous_default);
    assert!(!migration.removed_passthrough_apps);
    assert_eq!(s.style_default_version, CURRENT_STYLE_VERSION);
    assert_eq!(s.animation_time_ms, 190.0);
    assert_eq!(s.acceleration_max, 8.0);
    assert!(!s.motion_options.physics);
    assert_eq!(s.motion_mode(), MotionMode::Legacy);
    assert!(!s.migrate_default_style().changed);
}

#[test]
fn duplicate_keys_and_partial_json_follow_serde_rules() {
    // Accepted serde behaviour (documented in the module docs): duplicated
    // known fields fail deserialization (the app treats the file as corrupt);
    // duplicated unknown keys are last-wins in `extra`.
    assert!(
        serde_json::from_str::<AppSettings>(r#"{"step_size_px":120,"step_size_px":144}"#).is_err()
    );
    assert!(serde_json::from_str::<AppSettings>(
        r#"{"profiles":[{"id":"p","step_size_px":120,"step_size_px":144}]}"#
    )
    .is_err());
    let s: AppSettings = serde_json::from_str(r#"{"some_future":1,"some_future":2}"#).unwrap();
    assert_eq!(s.extra["some_future"], serde_json::json!(2));
    let s: AppSettings =
        serde_json::from_str(r#"{"motion_options":{"precision":"unit","future":1,"future":2}}"#)
            .unwrap();
    assert_eq!(s.motion_options.extra["future"], serde_json::json!(2));

    // Partial JSON: missing fields get their defaults and unknown enum values
    // fall back to the field default instead of failing the load.
    let s: AppSettings = serde_json::from_str(
        r#"{"easing_mode":"FutureCurve","wheel_output_mode":"Future","future":{"x":1}}"#,
    )
    .unwrap();
    assert_eq!(s.easing_mode, EasingMode::QuinticOut);
    assert_eq!(s.wheel_output_mode, WheelOutputMode::SmoothPulses);
    assert_eq!(s.step_size_px, DEFAULT_STYLE_STEP_PX);
    assert_eq!(s.motion_mode(), MotionMode::Physics);
    assert_eq!(s.extra["future"], serde_json::json!({"x": 1}));
    // A completely empty object is a valid config: every field defaults, and
    // the missing style marker deserializes as 0 so the one-time migration
    // runs once (see `legacy_style_version`).
    let s: AppSettings = serde_json::from_str("{}").unwrap();
    assert_eq!(s.style_default_version, 0);
    assert_eq!(s.step_size_px, DEFAULT_STYLE_STEP_PX);
    assert_eq!(s.hotkey_accelerator, DEFAULT_HOTKEY_ACCELERATOR);
    assert_eq!(s.motion_mode(), MotionMode::Physics);
}

#[test]
fn max_speed_px_s_sanitize_matches_engine_unlimited_semantics() {
    // S-2: zero/negative/non-finite caps mean "unlimited" (`None`) like the
    // engine/WASM; positive caps clamp to 600..=100000. `Some(0)` used to
    // become a 600 px/s cap only on the sanitize path.
    let cases: [(Option<f64>, Option<f64>); 10] = [
        (None, None),
        (Some(0.0), None),
        (Some(-0.0), None),
        (Some(-100.0), None),
        (Some(f64::NAN), None),
        (Some(f64::INFINITY), None),
        (Some(f64::NEG_INFINITY), None),
        (Some(500.0), Some(MIN_SPEED_CAP_PX_S)),
        (Some(1234.0), Some(1234.0)),
        (Some(1e9), Some(MAX_SPEED_CAP_PX_S)),
    ];
    for (input, expected) in cases {
        let mut s = AppSettings::default();
        s.max_speed_px_s = input;
        s.sanitize();
        assert_eq!(s.max_speed_px_s, expected, "global cap {input:?}");

        let mut profile = ScrollProfile::default();
        profile.id = "p".into();
        profile.max_speed_px_s = input;
        let mut s = AppSettings::default();
        s.profiles.push(profile);
        s.sanitize();
        assert_eq!(
            s.profiles[0].max_speed_px_s, expected,
            "profile cap {input:?}"
        );
    }
    // The normalised value round-trips as JSON null.
    let mut s = AppSettings::default();
    s.max_speed_px_s = Some(0.0);
    s.sanitize();
    let json = serde_json::to_string(&s).unwrap();
    assert!(json.contains(r#""max_speed_px_s":null"#), "{json}");
}

#[test]
fn hotkey_sanitize_canonicalises_and_repairs_invalid_values() {
    // Default remains Ctrl+Alt+S.
    let mut s = AppSettings::default();
    s.sanitize();
    assert_eq!(s.hotkey_accelerator, "Ctrl+Alt+S");

    // Valid accelerators are canonicalised (case, whitespace, modifier order,
    // alias key names).
    for (input, expected) in [
        ("  control + alt + s  ", "Ctrl+Alt+S"),
        ("ctrl+shift+f12", "Ctrl+Shift+F12"),
        ("super+shift+delete", "Shift+Win+Delete"),
        ("alt+ctrl+pgup", "Ctrl+Alt+PageUp"),
        ("Ctrl+Alt+Space", "Ctrl+Alt+Space"),
        ("F11", "F11"),
        ("Ctrl+F12", "Ctrl+F12"),
        ("Win+F12", "Win+F12"),
        ("Ctrl+S", "Ctrl+S"),
    ] {
        let mut s = AppSettings::default();
        s.hotkey_accelerator = input.to_owned();
        s.sanitize();
        assert_eq!(s.hotkey_accelerator, expected, "input {input:?}");
        assert_eq!(
            parse_hotkey(&s.hotkey_accelerator)
                .unwrap()
                .to_accelerator(),
            expected,
            "canonical form must be stable for {input:?}"
        );
    }

    // Malformed or Windows-reserved accelerators are repaired to the default
    // so an unregistrable hotkey never persists in settings.
    for bad in [
        "Ctrl+Alt+Del",
        "Ctrl+Alt+Delete",
        "F12",
        "f12",
        "Shift+F12",
        "  shift + f12  ",
        "Ctrl+",
        "Ctrl+Alt+S+",
        "Ctrl++S",
        "Ctrl+Alt+F0",
        "Ctrl+F01",
        "Hyper+Ctrl+S",
        "S",
    ] {
        let mut s = AppSettings::default();
        s.hotkey_accelerator = bad.to_owned();
        s.sanitize();
        assert_eq!(
            s.hotkey_accelerator, DEFAULT_HOTKEY_ACCELERATOR,
            "input {bad:?}"
        );
    }

    // An empty accelerator is the "no global hotkey" state that the platform
    // unregisters and the UI Clear button writes; it stays empty instead of
    // being reset to the default.
    for empty in ["", "   "] {
        let mut s = AppSettings::default();
        s.hotkey_accelerator = empty.to_owned();
        s.sanitize();
        assert_eq!(s.hotkey_accelerator, "", "input {empty:?}");
    }
    // Sanitising is idempotent.
    let mut s = AppSettings::default();
    s.hotkey_accelerator = "  control+alt+s ".into();
    s.sanitize();
    let once = s.hotkey_accelerator.clone();
    s.sanitize();
    assert_eq!(s.hotkey_accelerator, once);
}

#[test]
fn hotkey_parser_rejects_malformed_and_reserved_chords() {
    for bad in [
        "",
        "   ",
        "Ctrl+",
        "Ctrl++",
        "Ctrl+Alt++",
        "Ctrl+Alt+S+",
        "Ctrl++S",
        "Ctrl + + S",
        "Alt+A+B",
        "Ctrl+Alt",
        "Ctrl+Alt+Shift",
        "S",
        "1",
        "Space",
        "Ctrl+Alt+Del",
        "Ctrl+Alt+Delete",
        "ctrl+alt+del",
        "F12",
        "f12",
        "Shift+F12",
        "shift+f12",
        "Shift + F12",
        "Ctrl+F0",
        "Ctrl+F01",
        "Ctrl+F25",
        "Ctrl+F001",
        "Hyper+Ctrl+S",
        "Ctrl+Alt+é",
        "Ctrl+Alt+Ctrl+S+???",
    ] {
        assert!(parse_hotkey(bad).is_none(), "should reject {bad:?}");
    }
    // Only the exact Ctrl+Alt+Del secure-attention chord is reserved; extra
    // modifiers or other keys remain valid.
    assert!(parse_hotkey("Ctrl+Alt+Shift+Del").is_some());
    assert!(parse_hotkey("Ctrl+Shift+Del").is_some());
    assert!(parse_hotkey("Win+Ctrl+Alt+Del").is_some());

    // F12 is Windows-reserved unless Ctrl, Alt or Win is held: bare F12 and
    // Shift+F12 are rejected; the modifier chords and the other function keys
    // remain valid (F1-F11, F13-F24).
    for bad_f12 in ["F12", "f12", "Shift+F12", "shift + f12", "  F12  "] {
        assert!(
            parse_hotkey(bad_f12).is_none(),
            "should reject reserved {bad_f12:?}"
        );
    }
    for (input, canonical) in [
        ("Ctrl+F12", "Ctrl+F12"),
        ("Alt+F12", "Alt+F12"),
        ("Win+F12", "Win+F12"),
        ("Shift+Ctrl+F12", "Ctrl+Shift+F12"),
        ("Ctrl+Alt+Win+Shift+F12", "Ctrl+Alt+Shift+Win+F12"),
        ("F11", "F11"),
        ("F13", "F13"),
        ("F24", "F24"),
    ] {
        let parsed = parse_hotkey(input).unwrap_or_else(|| panic!("should accept {input:?}"));
        assert_eq!(parsed.to_accelerator(), canonical, "input {input:?}");
    }

    // Valid edges: spaces around '+', case-insensitivity, modifier aliases,
    // canonical key names and canonical modifier order.
    for (input, canonical) in [
        ("Ctrl + Alt + S", "Ctrl+Alt+S"),
        ("control+alt+s", "Ctrl+Alt+S"),
        ("Win+Super+Meta+Alt+F1", "Alt+Win+F1"),
        ("f1", "F1"),
        ("F24", "F24"),
        ("Ctrl+PgUp", "Ctrl+PageUp"),
        ("Ctrl+Del", "Ctrl+Delete"),
        ("Ctrl+Alt+Shift+S", "Ctrl+Alt+Shift+S"),
        ("Ctrl+Alt+Del+Shift", "Ctrl+Alt+Shift+Delete"),
    ] {
        let parsed = parse_hotkey(input).unwrap_or_else(|| panic!("should accept {input:?}"));
        assert_eq!(parsed.to_accelerator(), canonical, "input {input:?}");
    }
    // The default accelerator remains valid and canonical.
    assert_eq!(
        parse_hotkey(DEFAULT_HOTKEY_ACCELERATOR)
            .unwrap()
            .to_accelerator(),
        "Ctrl+Alt+S"
    );
}

#[test]
fn profile_id_hygiene_repairs_ids_and_references() {
    fn profile(id: &str, step: f64) -> ScrollProfile {
        let mut p = ScrollProfile::default();
        p.id = id.into();
        p.name = format!("name-{id}");
        p.step_size_px = step;
        p
    }
    let mut s = AppSettings::default();
    s.profiles = vec![
        profile("__disabled__", 500.0),
        profile("", 600.0),
        profile("   ", 700.0),
        profile("  p1  ", 100.0),
        profile("p1", 200.0),
        profile("p2", 300.0),
    ];
    s.set_app_profile("Chrome.EXE", " p1 ");
    s.set_app_profile("edge", "__disabled__ ");
    s.set_app_profile("empty", "");
    s.set_app_profile("ghost", "missing");
    s.set_app_profile("keep", "__disabled__");
    let mut mon1 = MonitorProfile {
        device_name: r"\\.\DISPLAY1".into(),
        friendly_name: "One".into(),
        profile_id: " p1 ".into(),
        ..Default::default()
    };
    mon1.extra
        .insert("future_mon_field".into(), serde_json::json!(31));
    let mut mon2 = MonitorProfile {
        device_name: r"\\.\DISPLAY2".into(),
        friendly_name: "Two".into(),
        profile_id: "ghost".into(),
        ..Default::default()
    };
    mon2.extra
        .insert("future_mon_field".into(), serde_json::json!(32));
    s.monitor_profiles = vec![
        mon1,
        mon2,
        MonitorProfile {
            device_name: r"\\.\DISPLAY3".into(),
            friendly_name: "Three".into(),
            profile_id: PROFILE_DISABLED.into(),
            ..Default::default()
        },
        MonitorProfile {
            device_name: r"\\.\DISPLAY4".into(),
            friendly_name: "Four".into(),
            profile_id: "  ".into(),
            ..Default::default()
        },
    ];
    let mut binding1 = AppMonitorProfile {
        process_name: "Chrome.EXE".into(),
        device_name: r"\\.\DISPLAY1".into(),
        friendly_name: "One".into(),
        profile_id: "p1".into(),
        ..Default::default()
    };
    binding1
        .extra
        .insert("future_appmon_field".into(), serde_json::json!(41));
    s.app_monitor_profiles = vec![
        binding1,
        AppMonitorProfile {
            process_name: "firefox.exe".into(),
            device_name: r"\\.\DISPLAY1".into(),
            friendly_name: "One".into(),
            profile_id: "ghost".into(),
            ..Default::default()
        },
        AppMonitorProfile {
            process_name: "edge.exe".into(),
            device_name: r"\\.\DISPLAY2".into(),
            friendly_name: "Two".into(),
            profile_id: " p2 ".into(),
            ..Default::default()
        },
    ];
    s.sanitize();

    // Empty and reserved profile IDs are dropped; duplicate IDs keep the first
    // profile (matching routing's first-wins lookup); IDs are trimmed; known
    // numeric fields are still sanitised.
    let ids: Vec<&str> = s.profiles.iter().map(|p| p.id.as_str()).collect();
    assert_eq!(ids, vec!["p1", "p2"]);
    assert_eq!(s.profile_by_id("p1").unwrap().step_size_px, 100.0);
    assert_eq!(s.profile_by_id(" p1 ").unwrap().step_size_px, 100.0);
    assert!(s.profile_by_id("").is_none());
    assert!(s.profile_by_id("   ").is_none());
    assert!(s.profile_by_id(PROFILE_DISABLED).is_none());
    assert!(s.profile_by_id("ghost").is_none());
    assert!(s.profile_by_id_mut(PROFILE_DISABLED).is_none());
    assert!(s.profile_by_id_mut("").is_none());
    assert_eq!(s.profile_by_id_mut("p2").unwrap().step_size_px, 300.0);

    // App bindings are canonicalised/trimmed; unknown and empty references are
    // pruned; the disabled sentinel and valid trimmed IDs stay.
    assert_eq!(s.app_profiles.get("chrome").map(String::as_str), Some("p1"));
    assert_eq!(
        s.app_profiles.get("edge").map(String::as_str),
        Some(PROFILE_DISABLED)
    );
    assert_eq!(
        s.app_profiles.get("keep").map(String::as_str),
        Some(PROFILE_DISABLED)
    );
    assert!(!s.app_profiles.contains_key("empty"));
    assert!(!s.app_profiles.contains_key("ghost"));
    assert_eq!(s.app_profiles.len(), 3);

    // Monitor bindings: DISPLAY1 (p1) and DISPLAY3 (disabled sentinel) stay;
    // ghost/blank references are pruned; unknown fields survive.
    assert_eq!(
        s.monitor_profiles
            .iter()
            .map(|m| m.device_name.as_str())
            .collect::<Vec<_>>(),
        vec![r"\\.\DISPLAY1", r"\\.\DISPLAY3"]
    );
    assert_eq!(s.monitor_profiles[0].profile_id, "p1");
    assert_eq!(
        s.monitor_profiles[0].extra["future_mon_field"],
        serde_json::json!(31)
    );
    assert_eq!(s.monitor_profiles[1].profile_id, PROFILE_DISABLED);

    // App+monitor bindings: valid/trimmed references stay (with extras),
    // unknown references are pruned.
    assert_eq!(s.app_monitor_profiles.len(), 2);
    let chrome_binding = s
        .app_monitor_profiles
        .iter()
        .find(|b| b.process_name == "chrome")
        .unwrap();
    assert_eq!(chrome_binding.profile_id, "p1");
    assert_eq!(
        chrome_binding.extra["future_appmon_field"],
        serde_json::json!(41)
    );
    assert!(s
        .app_monitor_profiles
        .iter()
        .any(|b| b.process_name == "edge" && b.profile_id == "p2"));

    // Sanitising is idempotent.
    let once = s.clone();
    s.sanitize();
    assert_eq!(s, once);

    // Routing resolves the trimmed first profile and the disabled sentinel.
    use crate::routing::{resolve_profile_choice, ProfileChoice};
    match resolve_profile_choice(&s, "chrome.exe", r"\\.\DISPLAY1") {
        ProfileChoice::Profile(p) => {
            assert_eq!(p.id, "p1");
            assert_eq!(p.step_size_px, 100.0);
        }
        other => panic!("chrome resolved to {other:?}"),
    }
    match resolve_profile_choice(&s, "edge.exe", r"\\.\DISPLAY9") {
        ProfileChoice::Disabled => {}
        other => panic!("edge resolved to {other:?}"),
    }
    // A dropped `ghost` app binding falls through to the monitor binding.
    match resolve_profile_choice(&s, "ghost.exe", r"\\.\DISPLAY1") {
        ProfileChoice::Profile(p) => assert_eq!(p.id, "p1"),
        other => panic!("ghost resolved to {other:?}"),
    }

    // remove_profile ignores the sentinel/empty ID (never deletes disabled
    // bindings) and removes a real profile plus all its bindings.
    s.remove_profile(PROFILE_DISABLED);
    assert!(s.app_profiles.contains_key("edge"));
    assert!(s
        .monitor_profiles
        .iter()
        .any(|m| m.profile_id == PROFILE_DISABLED));
    s.remove_profile("");
    assert_eq!(s.profiles.len(), 2);
    s.remove_profile(" p1 ");
    assert_eq!(
        s.profiles.iter().map(|p| p.id.as_str()).collect::<Vec<_>>(),
        vec!["p2"]
    );
    assert!(!s.app_profiles.contains_key("chrome"));
    assert_eq!(
        s.monitor_profiles
            .iter()
            .map(|m| m.device_name.as_str())
            .collect::<Vec<_>>(),
        vec![r"\\.\DISPLAY3"]
    );
    assert_eq!(s.app_monitor_profiles.len(), 1);
    assert_eq!(s.app_monitor_profiles[0].process_name, "edge");
}

#[test]
fn sanitize_dedupes_device_and_app_monitor_entries_and_drops_empty_keys() {
    let mut s = AppSettings::default();
    let mut p1 = ScrollProfile::default();
    p1.id = "p1".into();
    p1.name = "One".into();
    let mut p2 = ScrollProfile::default();
    p2.id = "p2".into();
    p2.name = "Two".into();
    s.profiles = vec![p1, p2];

    let mut first_device = DeviceProfile {
        device_key: " VID_1 ".into(),
        name: "Mouse One".into(),
        enabled: Some(true),
        step_size_px: Some(200.0),
        speed_multiplier: Some(1.5),
        ..DeviceProfile::default()
    };
    first_device
        .extra
        .insert("future_device_field".into(), serde_json::json!(7));
    s.device_profiles = vec![
        first_device,
        DeviceProfile {
            device_key: "vid_1".into(),
            name: "Duplicate".into(),
            enabled: Some(false),
            step_size_px: Some(400.0),
            ..DeviceProfile::default()
        },
        DeviceProfile {
            device_key: "   ".into(),
            name: "Empty key".into(),
            step_size_px: Some(300.0),
            ..DeviceProfile::default()
        },
        DeviceProfile {
            device_key: "VID_2".into(),
            name: String::new(),
            step_size_px: Some(150.0),
            ..DeviceProfile::default()
        },
    ];
    s.monitor_profiles = vec![
        MonitorProfile {
            device_name: "   ".into(),
            friendly_name: "Blank".into(),
            profile_id: "p1".into(),
            ..Default::default()
        },
        MonitorProfile {
            device_name: r" \\.\DISPLAY1 ".into(),
            friendly_name: "Primary".into(),
            profile_id: "p1".into(),
            ..Default::default()
        },
    ];
    let mut first_binding = AppMonitorProfile {
        process_name: "Chrome.EXE".into(),
        device_name: r"\\.\DISPLAY1".into(),
        friendly_name: "One".into(),
        profile_id: "p1".into(),
        ..Default::default()
    };
    first_binding
        .extra
        .insert("future_appmon_field".into(), serde_json::json!(8));
    s.app_monitor_profiles = vec![
        first_binding,
        AppMonitorProfile {
            process_name: "chrome.exe".into(),
            device_name: r"\\.\display1".into(),
            friendly_name: "Duplicate".into(),
            profile_id: "p2".into(),
            ..Default::default()
        },
        AppMonitorProfile {
            process_name: "   ".into(),
            device_name: r"\\.\DISPLAY2".into(),
            friendly_name: "No process".into(),
            profile_id: "p1".into(),
            ..Default::default()
        },
        AppMonitorProfile {
            process_name: "firefox.exe".into(),
            device_name: "  ".into(),
            friendly_name: "No device".into(),
            profile_id: "p1".into(),
            ..Default::default()
        },
        AppMonitorProfile {
            process_name: "edge.exe".into(),
            device_name: r"\\.\DISPLAY2".into(),
            friendly_name: "Two".into(),
            profile_id: "p2".into(),
            ..Default::default()
        },
    ];
    s.sanitize();

    // Device profiles: empty key dropped, duplicate device_key keeps first,
    // an empty display name with a valid key is preserved.
    assert_eq!(
        s.device_profiles
            .iter()
            .map(|d| d.device_key.as_str())
            .collect::<Vec<_>>(),
        vec!["vid_1", "vid_2"]
    );
    assert_eq!(s.device_profiles[0].name, "Mouse One");
    assert_eq!(s.device_profiles[0].enabled, Some(true));
    assert_eq!(s.device_profiles[0].step_size_px, Some(200.0));
    assert_eq!(s.device_profiles[0].speed_multiplier, Some(1.5));
    assert_eq!(
        s.device_profiles[0].extra["future_device_field"],
        serde_json::json!(7)
    );
    assert_eq!(s.device_profiles[1].step_size_px, Some(150.0));

    // Monitor profiles: empty device_name dropped, valid name trimmed.
    assert_eq!(s.monitor_profiles.len(), 1);
    assert_eq!(s.monitor_profiles[0].device_name, r"\\.\DISPLAY1");
    assert_eq!(s.monitor_profiles[0].profile_id, "p1");

    // App+monitor: duplicate (process, device) keeps the first entry and its
    // extras; empty process/device names are dropped; other keys remain.
    assert_eq!(s.app_monitor_profiles.len(), 2);
    let chrome = s
        .app_monitor_profiles
        .iter()
        .find(|b| b.process_name == "chrome")
        .expect("chrome binding");
    assert_eq!(chrome.process_name, "chrome");
    assert_eq!(chrome.device_name, r"\\.\DISPLAY1");
    assert_eq!(chrome.profile_id, "p1");
    assert_eq!(chrome.extra["future_appmon_field"], serde_json::json!(8));
    let edge = s
        .app_monitor_profiles
        .iter()
        .find(|b| b.process_name == "edge")
        .expect("edge binding");
    assert_eq!(edge.device_name, r"\\.\DISPLAY2");
    assert_eq!(edge.profile_id, "p2");

    // Sanitising is idempotent.
    let once = s.clone();
    s.sanitize();
    assert_eq!(s, once);
}
