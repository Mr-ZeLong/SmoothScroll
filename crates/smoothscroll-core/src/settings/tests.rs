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
        (144.0, 260.0, 20.0, 4.0, 5.0)
    );
    assert_eq!(s.easing_mode, EasingMode::QuinticOut);
    assert_eq!(s.motion_options.precision, Precision::Unit);
    assert!(s.motion_options.physics);
    assert!(!s.motion_options.adaptive);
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
            (144.0, 260.0, 20.0, 4.0, 5.0),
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
        (144.0, 260.0, 20.0, 4.0, 5.0)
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
    assert_eq!(s.animation_time_ms, 260.0);
    assert_eq!(s.acceleration_max, 4.0);
    assert!(s.motion_options.physics);
    assert!(!s.motion_options.flick_momentum);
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
fn v3_wechat_passthrough_is_reverted_to_physics() {
    // v3 (short-lived) added a default weixin -> Disabled binding. Native
    // WeChat scroll did not fix the 公众号 list and felt worse than Physics
    // elsewhere, so v4 removes that default binding again.
    let mut s = AppSettings::default();
    s.style_default_version = 3;
    s.app_profiles
        .insert("weixin".to_owned(), PROFILE_DISABLED.to_owned());
    let migration = s.migrate_default_style();
    assert!(migration.changed);
    assert_eq!(migration.replaced_preset, None);
    assert!(!migration.upgraded_previous_default);
    assert!(migration.removed_passthrough_apps);
    assert_eq!(s.style_default_version, CURRENT_STYLE_VERSION);
    // Feel stays on Physics 144/260/20/4.
    assert_eq!(s.animation_time_ms, 260.0);
    assert_eq!(s.acceleration_max, 4.0);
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
    let mut s = AppSettings::default();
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
    let mut s = AppSettings::default();
    s.style_default_version = 3;
    s.app_profiles
        .insert("Weixin.EXE".to_owned(), PROFILE_DISABLED.to_owned());
    let migration = s.migrate_default_style();
    assert!(migration.removed_passthrough_apps);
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
        let mut s = AppSettings::default();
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
    let mut s = AppSettings::default();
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
    });
    s.monitor_profiles.push(MonitorProfile {
        device_name: r"\\.\DISPLAY2".into(),
        friendly_name: "Second".into(),
        profile_id: "deleted".into(),
    });
    s.monitor_profiles.push(MonitorProfile {
        device_name: r"\\.\DISPLAY3".into(),
        friendly_name: "Third".into(),
        profile_id: PROFILE_DISABLED.into(),
    });
    s.app_monitor_profiles.push(AppMonitorProfile {
        process_name: "Firefox.exe".into(),
        device_name: r"\\.\DISPLAY1".into(),
        friendly_name: "Primary".into(),
        profile_id: "p_app".into(),
    });
    s.app_monitor_profiles.push(AppMonitorProfile {
        process_name: "Firefox.exe".into(),
        device_name: r"\\.\DISPLAY2".into(),
        friendly_name: "Second".into(),
        profile_id: "deleted".into(),
    });
    s.app_monitor_profiles.push(AppMonitorProfile {
        process_name: "Chrome.exe".into(),
        device_name: r"\\.\DISPLAY1".into(),
        friendly_name: "Primary".into(),
        profile_id: PROFILE_DISABLED.into(),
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
    });
    empty.monitor_profiles.push(MonitorProfile {
        device_name: r"\\.\DISPLAY2".into(),
        friendly_name: "Second".into(),
        profile_id: PROFILE_DISABLED.into(),
    });
    empty.app_monitor_profiles.push(AppMonitorProfile {
        process_name: "chrome.exe".into(),
        device_name: r"\\.\DISPLAY1".into(),
        friendly_name: "Primary".into(),
        profile_id: "deleted".into(),
    });
    empty.app_monitor_profiles.push(AppMonitorProfile {
        process_name: "chrome.exe".into(),
        device_name: r"\\.\DISPLAY2".into(),
        friendly_name: "Second".into(),
        profile_id: PROFILE_DISABLED.into(),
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
    });
    s.app_monitor_profiles.push(AppMonitorProfile {
        process_name: "weixin.exe".into(),
        device_name: r"\\.\DISPLAY2".into(),
        friendly_name: "Second".into(),
        profile_id: "p1".into(),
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
    // function keys remain allowed (matching the UI recorder).
    assert!(parse_hotkey("S").is_none());
    assert!(parse_hotkey("1").is_none());
    assert!(parse_hotkey("Space").is_none());
    assert!(parse_hotkey("Tab").is_none());
    assert!(parse_hotkey("F12").is_some());
    assert_eq!(parse_hotkey("F12").unwrap().to_accelerator(), "F12");
    assert!(parse_hotkey("Ctrl+S").is_some());
    assert!(parse_hotkey("Shift+Space").is_some());
    assert!(parse_hotkey("Win+F12").is_some());
    assert!(parse_hotkey("Ctrl+Alt").is_none());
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
