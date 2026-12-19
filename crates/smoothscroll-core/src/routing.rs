//! Pure routing: decide whether a wheel event is smoothed or passed through
//! untouched, and resolve the effective profile/settings for it.
//!
//! The Windows layer gathers a small `RouteInput` (process name, monitor,
//! modifiers, elevated/UWP flags, device key) and calls [`resolve_route`].
//! Everything here is deterministic and unit-testable off-Windows.

use crate::settings::{
    canonical_process_key, AppSettings, EasingMode, EngineTiming, MotionMode, MotionOptions,
    Precision, QuickScrollModifier, RespectReduceMotion, ScrollProfile, ShiftWheelBehavior,
    WheelOutputMode, ALL_MONITORS, DEFAULT_PROFILE_ID, PROFILE_DISABLED,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Modifiers {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
}

impl Modifiers {
    pub fn matches_quick(self, modifier: QuickScrollModifier) -> bool {
        match modifier {
            QuickScrollModifier::None => false,
            QuickScrollModifier::Ctrl => self.ctrl && !self.alt && !self.shift,
            QuickScrollModifier::Alt => self.alt && !self.ctrl && !self.shift,
            QuickScrollModifier::Shift => self.shift && !self.ctrl && !self.alt,
            QuickScrollModifier::CtrlAlt => self.ctrl && self.alt && !self.shift,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Axis {
    Vertical,
    Horizontal,
}

impl Axis {
    pub fn as_str(self) -> &'static str {
        match self {
            Axis::Vertical => "vertical",
            Axis::Horizontal => "horizontal",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputSource {
    Wheel,
    HighResWheel,
    Touchpad,
}

impl InputSource {
    pub fn as_str(self) -> &'static str {
        match self {
            InputSource::Wheel => "Wheel",
            InputSource::HighResWheel => "HighResWheel",
            InputSource::Touchpad => "Touchpad",
        }
    }
}

/// Classify raw wheel hardware from the delta pattern. Standard notched wheels
/// report multiples of 120; high-resolution wheels and precision touchpads
/// report finer increments. `is_touchpad_device` comes from Raw Input/HID
/// detection when available.
pub fn classify_input_source(delta: i32, is_touchpad_device: bool) -> InputSource {
    if is_touchpad_device {
        return InputSource::Touchpad;
    }
    let abs = delta.unsigned_abs();
    if abs.is_multiple_of(120) {
        InputSource::Wheel
    } else {
        InputSource::HighResWheel
    }
}

/// Why an event was passed through without smoothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PassReason {
    OwnWindow,
    Disabled,
    AppExcluded,
    AppProfileDisabled,
    ProfileDisabled,
    DeviceBypass,
    GameMode,
    WindowsNativeApp,
    TargetElevated,
    RawOutputMode,
    HorizontalSmoothingOff,
    TouchpadSmoothingOff,
    CtrlPassthrough,
    ZoomDisabled,
    AltPassthrough,
    NoProfile,
}

impl PassReason {
    pub fn code(self) -> &'static str {
        match self {
            PassReason::OwnWindow => "own-window",
            PassReason::Disabled => "disabled",
            PassReason::AppExcluded => "app-excluded",
            PassReason::AppProfileDisabled => "app-profile-disabled",
            PassReason::ProfileDisabled => "profile-disabled",
            PassReason::DeviceBypass => "device-bypass",
            PassReason::GameMode => "game-mode",
            PassReason::WindowsNativeApp => "windows-native-app",
            PassReason::TargetElevated => "target-elevated",
            PassReason::RawOutputMode => "raw-output",
            PassReason::HorizontalSmoothingOff => "horizontal-smoothing-off",
            PassReason::TouchpadSmoothingOff => "touchpad-smoothing-off",
            PassReason::CtrlPassthrough => "ctrl-passthrough",
            PassReason::ZoomDisabled => "zoom-disabled",
            PassReason::AltPassthrough => "alt-passthrough",
            PassReason::NoProfile => "no-profile",
        }
    }
}

/// Fully resolved configuration for one captured wheel event. Mirrors the
/// fields the engine and platform need; profile/device overlays are already
/// applied.
#[derive(Clone, Debug, PartialEq)]
pub struct EffectiveConfig {
    pub profile_id: Option<String>,
    pub profile_name: Option<String>,
    pub step_size_px: f64,
    pub animation_time_ms: f64,
    pub max_velocity: f64,
    pub acceleration_max: f64,
    pub tail_to_head_ratio: f64,
    pub animation_easing: bool,
    pub easing_mode: EasingMode,
    pub motion_options: MotionOptions,
    pub motion_mode: MotionMode,
    /// True only when the event should run through the V3 native motion path.
    pub v3_active: bool,
    pub shift_wheel_behavior: ShiftWheelBehavior,
    pub wheel_output_mode: WheelOutputMode,
    /// Effective direction/horizontal switches after the
    /// device > app/monitor profile > global overlay. Reverse direction flips
    /// vertical, converted and physical horizontal deltas; horizontal invert
    /// composes with it on horizontal axes.
    pub reverse_wheel_direction: bool,
    pub horizontal_smoothness: bool,
    pub coast_brake_on_reversal: bool,
    pub max_speed_px_s: Option<f64>,
    pub high_res_soft_knee_boost: f64,
    pub high_res_grab_grace_ms: f64,
    pub screen_span_scale: bool,
    pub engine_timing: EngineTiming,
    pub compositor_pacing: bool,
    /// Multiplies target travel: quick/precise scroll, zoom sensitivity and
    /// device speed multiplier are folded in here.
    pub speed_scale: f64,
    /// Screen-span normalization factor: `clamp(monitor_height_px / 1080,
    /// 0.85, 1.35)` when enabled, otherwise 1.0. Kept separate from
    /// `speed_scale` because the WASM applies it after the high-res soft-knee
    /// factor (target = base * accel * soft_knee * screen_span * speed).
    pub screen_span_factor: f64,
    pub touchpad_acceleration_factor: f64,
    /// Output quantization quantum: 1 (Fine), 12 (Legacy/V3), 120 (whole notches).
    pub quantum: u32,
    /// Emit the total travel immediately (reduce motion / animation disabled).
    pub instant: bool,
}

impl EffectiveConfig {
    pub fn default_from(settings: &AppSettings) -> Self {
        Self {
            profile_id: None,
            profile_name: None,
            step_size_px: settings.step_size_px,
            animation_time_ms: settings.animation_time_ms,
            max_velocity: settings.max_velocity,
            acceleration_max: settings.acceleration_max,
            tail_to_head_ratio: settings.tail_to_head_ratio,
            animation_easing: settings.animation_easing,
            easing_mode: settings.easing_mode,
            motion_options: settings.motion_options.clone(),
            motion_mode: settings.motion_mode(),
            v3_active: false,
            shift_wheel_behavior: settings.shift_wheel_behavior,
            wheel_output_mode: settings.wheel_output_mode,
            reverse_wheel_direction: settings.reverse_wheel_direction,
            horizontal_smoothness: settings.horizontal_smoothness,
            coast_brake_on_reversal: settings.coast_brake_on_reversal,
            max_speed_px_s: settings.max_speed_px_s,
            high_res_soft_knee_boost: settings.high_res_soft_knee_boost,
            high_res_grab_grace_ms: settings.high_res_grab_grace_ms,
            screen_span_scale: settings.screen_span_scale,
            engine_timing: settings.engine_timing,
            compositor_pacing: settings.compositor_pacing,
            speed_scale: 1.0,
            screen_span_factor: 1.0,
            touchpad_acceleration_factor: settings.touchpad_acceleration_factor,
            quantum: 12,
            instant: false,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct RouteFlags {
    pub zoom: bool,
    pub shift_converted: bool,
    pub vertical_to_horizontal: bool,
    pub quick_scroll: bool,
    pub precise_scroll: bool,
    pub discrete_wheel: bool,
    pub high_res: bool,
    pub touchpad: bool,
    pub reduced_motion: bool,
}

/// Everything the router needs to know about one physical wheel event.
#[derive(Clone, Debug)]
pub struct RouteInput<'a> {
    /// Process executable name, e.g. `chrome.exe` or `msedge`.
    pub process_name: &'a str,
    /// Monitor device name from `MONITORINFOEXW.szDevice`, e.g. `\\.\DISPLAY1`.
    pub monitor_device_name: &'a str,
    /// Monitor height in physical pixels (for screen-span normalization).
    pub monitor_height_px: f64,
    /// Raw Input device key (`vid_xxxx&pid_yyyy`) when available.
    pub device_key: Option<&'a str>,
    pub modifiers: Modifiers,
    pub axis: Axis,
    pub source: InputSource,
    pub delta: i32,
    /// Target window belongs to an elevated process.
    pub target_elevated: bool,
    /// Target is one of the built-in Windows/UWP apps with native smooth
    /// scrolling (or `ApplicationFrameHost`).
    pub target_windows_app: bool,
    /// OS "reduce motion"/"show animations" preference.
    pub os_reduce_motion: bool,
    /// Event targets SmoothScroll's own UI (never intercept).
    pub own_window: bool,
}

/// Result of routing one event. When `capture` is false the platform must call
/// the next hook / let the raw event through; `pass` explains why.
#[derive(Clone, Debug)]
pub struct RouteDecision {
    pub capture: bool,
    pub pass: Option<PassReason>,
    pub axis: Axis,
    /// Signed input delta handed to the engine (direction already resolved and
    /// touchpad pixel multiplier applied). Magnitude remains in wheel units.
    pub delta: f64,
    pub process_name: String,
    pub source: InputSource,
    pub effective: EffectiveConfig,
    pub flags: RouteFlags,
}

impl RouteDecision {
    fn pass(mut effective: EffectiveConfig, reason: PassReason, input: &RouteInput<'_>) -> Self {
        // Populate basic fields so diagnostics can show what would have applied.
        effective.v3_active = false;
        effective.motion_mode = MotionMode::Legacy;
        Self {
            capture: false,
            pass: Some(reason),
            axis: input.axis,
            delta: input.delta as f64,
            process_name: input.process_name.to_owned(),
            source: input.source,
            effective,
            flags: RouteFlags::default(),
        }
    }
}

/// Resolve the profile selected for `(process, monitor)`, including disabled
/// bindings. Precedence: app+monitor > app > monitor > global.
pub fn resolve_profile_choice<'a>(
    settings: &'a AppSettings,
    process_name: &str,
    monitor_device_name: &str,
) -> ProfileChoice<'a> {
    let wanted = canonical_process_key(process_name);
    let wanted_display = if wanted.is_empty() {
        String::new()
    } else {
        format!("{wanted}.exe")
    };

    // 1. App + monitor binding. An unknown/deleted profile ID falls through to
    // the next precedence level instead of jumping straight to Global.
    if !wanted.is_empty() && !monitor_device_name.is_empty() {
        if let Some(binding) = settings.app_monitor_profiles.iter().find(|p| {
            canonical_process_key(&p.process_name) == wanted
                && p.device_name.eq_ignore_ascii_case(monitor_device_name)
        }) {
            if let Some(choice) = choice_from_id(settings, &binding.profile_id) {
                return choice;
            }
        }
    }

    // 2. App binding (all monitors).
    if !wanted.is_empty() {
        if let Some(value) = settings.app_profile_entry(&wanted_display).or_else(|| {
            settings
                .app_profiles
                .iter()
                .find(|(k, _)| canonical_process_key(k) == wanted)
                .map(|(_, v)| v.as_str())
        }) {
            if let Some(choice) = choice_from_id(settings, value) {
                return choice;
            }
            // Unknown profile id: fall through to monitor/global like the old
            // backend's tolerant lookup.
        }
    }

    // 3. Monitor binding. Supports both a real profile and the disabled
    // sentinel; an unknown/deleted profile ID falls through to Global.
    if !monitor_device_name.is_empty() {
        if let Some(binding) = settings
            .monitor_profiles
            .iter()
            .find(|m| m.device_name.eq_ignore_ascii_case(monitor_device_name))
        {
            match choice_from_id(settings, &binding.profile_id) {
                Some(ProfileChoice::Disabled) => return ProfileChoice::MonitorDisabled,
                Some(choice) => return choice,
                None => {}
            }
        }
    }

    ProfileChoice::Global
}

#[derive(Clone, Debug)]
pub enum ProfileChoice<'a> {
    Global,
    Profile(&'a ScrollProfile),
    /// An app (or app+monitor) binding is set to Disabled (pass-through).
    Disabled,
    /// A monitor-only binding is set to Disabled (pass-through).
    MonitorDisabled,
}

fn choice_from_id<'a>(settings: &'a AppSettings, profile_id: &str) -> Option<ProfileChoice<'a>> {
    if profile_id == PROFILE_DISABLED {
        Some(ProfileChoice::Disabled)
    } else {
        settings
            .profile_by_id(profile_id)
            .map(ProfileChoice::Profile)
    }
}

/// Name shown in the tray panel for the selected profile.
pub fn profile_label(
    settings: &AppSettings,
    process_name: &str,
    monitor_device_name: &str,
) -> String {
    match resolve_profile_choice(settings, process_name, monitor_device_name) {
        ProfileChoice::Global => "Default (global)".to_owned(),
        ProfileChoice::Profile(p) => p.name.clone(),
        ProfileChoice::Disabled | ProfileChoice::MonitorDisabled => {
            "Disabled (pass-through)".to_owned()
        }
    }
}

/// Resolve routing for one wheel event.
pub fn resolve_route(settings: &AppSettings, input: &RouteInput<'_>) -> RouteDecision {
    let mut effective = EffectiveConfig::default_from(settings);
    let mut flags = RouteFlags::default();

    let device = input
        .device_key
        .map(|key| key.trim().to_ascii_lowercase())
        .and_then(|key| {
            settings
                .device_profiles
                .iter()
                .find(|d| d.device_key.trim().to_ascii_lowercase() == key)
        });

    // Own UI windows are never smoothed, even when a game/app profile would
    // otherwise capture.
    if input.own_window {
        return RouteDecision::pass(effective, PassReason::OwnWindow, input);
    }
    // Elevated targets cannot be safely injected without elevation; always
    // pass the physical event through (the old app did the same to stay
    // anti-cheat friendly).
    if input.target_elevated {
        return RouteDecision::pass(effective, PassReason::TargetElevated, input);
    }

    let device_mode = device.and_then(|d| d.enabled);
    if device_mode == Some(false) {
        return RouteDecision::pass(effective, PassReason::DeviceBypass, input);
    }
    let device_forced = device_mode == Some(true);

    // Global kill switch.
    if !settings.enabled && !device_forced {
        return RouteDecision::pass(effective, PassReason::Disabled, input);
    }

    // Game mode: keep raw input in known games.
    if settings.is_game(input.process_name) {
        return RouteDecision::pass(effective, PassReason::GameMode, input);
    }

    // Built-in Windows apps with native smooth scrolling.
    if settings.auto_disable_windows_apps
        && input.target_windows_app
        && !settings.force_enable_all_apps
        && !device_forced
    {
        return RouteDecision::pass(effective, PassReason::WindowsNativeApp, input);
    }

    // Legacy exclusions list.
    if !device_forced && settings.is_excluded(input.process_name) {
        return RouteDecision::pass(effective, PassReason::AppExcluded, input);
    }

    // Resolve profile (app+monitor > app > monitor > global).
    let profile_choice =
        resolve_profile_choice(settings, input.process_name, input.monitor_device_name);
    match profile_choice {
        ProfileChoice::Disabled if !device_forced => {
            return RouteDecision::pass(effective, PassReason::AppProfileDisabled, input);
        }
        ProfileChoice::MonitorDisabled if !device_forced => {
            return RouteDecision::pass(effective, PassReason::ProfileDisabled, input);
        }
        ProfileChoice::Profile(profile) => {
            effective.profile_id = Some(profile.id.clone());
            effective.profile_name = Some(profile.name.clone());
            overlay_profile(&mut effective, profile);
        }
        // Device force-enabled overrides disabled bindings; Global has no
        // profile overlay.
        ProfileChoice::Global | ProfileChoice::Disabled | ProfileChoice::MonitorDisabled => {}
    }

    // Per-device overrides (except mode, handled above).
    if let Some(device) = device {
        if let Some(v) = device.step_size_px {
            effective.step_size_px = v;
        }
        if let Some(v) = device.animation_time_ms {
            effective.animation_time_ms = v;
        }
        if let Some(v) = device.speed_multiplier {
            effective.speed_scale *= v;
        }
        if let Some(v) = device.high_res_soft_knee_boost {
            effective.high_res_soft_knee_boost = v;
        }
        if let Some(v) = device.high_res_grab_grace_ms {
            effective.high_res_grab_grace_ms = v;
        }
        // `device.high_res_threshold` is intentionally ignored: the real WASM
        // has no threshold field and never reads it.
    }

    // Effective direction decisions. `sign` multiplies the raw delta.
    // `reverse_wheel_direction` applies to vertical input, converted
    // horizontal input and physical horizontal input alike.
    let device_reverse = device.and_then(|d| d.reverse_wheel_direction);
    let device_horizontal = device.and_then(|d| d.horizontal_smoothness);

    // Precedence: device profile > app/monitor profile > global. `effective`
    // already carries the profile overlay (or the global default).
    let reverse_wheel = device_reverse.unwrap_or(effective.reverse_wheel_direction);
    let horizontal_smoothness = device_horizontal.unwrap_or(effective.horizontal_smoothness);
    effective.reverse_wheel_direction = reverse_wheel;
    effective.horizontal_smoothness = horizontal_smoothness;
    let vertical_to_horizontal = settings.converts_vertical_to_horizontal(input.process_name)
        || effective_profile_vertical_to_horizontal(settings, &effective, input);
    flags.vertical_to_horizontal = vertical_to_horizontal;

    // Modifier handling and axis/direction resolution.
    let mods = input.modifiers;
    let mut axis = input.axis;
    let mut sign: f64;
    let mut move_axis_to_horizontal = false;
    let quick = settings.quick_scroll_modifier;
    // Quick scroll is a plain-wheel speed modifier, so resolve it before the
    // Ctrl zoom / Alt / Ctrl+Alt passthrough branches; otherwise the Ctrl,
    // Alt and Ctrl+Alt quick-modifier options are unreachable when zoom or
    // passthrough is configured.
    let quick_active = input.axis == Axis::Vertical
        && quick != QuickScrollModifier::None
        && mods.matches_quick(quick);

    if input.axis == Axis::Vertical {
        // Ctrl+wheel: zoom (only when Ctrl is the isolated modifier).
        if !quick_active && mods.ctrl {
            if mods.alt || mods.shift {
                return RouteDecision::pass(effective, PassReason::CtrlPassthrough, input);
            }
            if settings.modifier_passthrough.ctrl {
                return RouteDecision::pass(effective, PassReason::CtrlPassthrough, input);
            }
            let smooth_zoom = effective_profile_smooth_zoom(settings, &effective, input);
            if !smooth_zoom || settings.wheel_output_mode == WheelOutputMode::Raw {
                return RouteDecision::pass(effective, PassReason::ZoomDisabled, input);
            }
            let (zoom_invert, zoom_sensitivity) =
                effective_profile_zoom(settings, &effective, input);
            flags.zoom = true;
            effective.speed_scale *= zoom_sensitivity.max(0.01);
            sign = if zoom_invert { -1.0 } else { 1.0 };
        } else if !quick_active && mods.alt && settings.modifier_passthrough.alt {
            return RouteDecision::pass(effective, PassReason::AltPassthrough, input);
        } else {
            // Plain vertical wheel (possibly Shift / Alt / quick modifier). A
            // quick-scroll chord falls through here so the configured quick
            // modifier is not stolen by zoom or passthrough.
            if mods.shift
                && effective.shift_wheel_behavior == ShiftWheelBehavior::ConvertToHorizontal
            {
                flags.shift_converted = true;
                move_axis_to_horizontal = true;
            } else if vertical_to_horizontal {
                move_axis_to_horizontal = true;
            }
            if move_axis_to_horizontal {
                axis = Axis::Horizontal;
                // Wheel up (positive) maps to scrolling left, like Shift+Wheel.
                let base = if reverse_wheel { 1.0 } else { -1.0 };
                sign = base;
            } else {
                sign = if reverse_wheel { -1.0 } else { 1.0 };
            }
            if settings.horizontal_invert && move_axis_to_horizontal {
                sign = -sign;
            }
        }
    } else {
        // Physical horizontal wheel / tilt wheel / touchpad horizontal.
        // `horizontal_smoothness` gates capture; when smoothed, the effective
        // reverse switch (device > profile > global) and global
        // `horizontal_invert` both flip the delta and compose with each other.
        if !horizontal_smoothness {
            return RouteDecision::pass(effective, PassReason::HorizontalSmoothingOff, input);
        }
        sign = if reverse_wheel ^ settings.horizontal_invert {
            -1.0
        } else {
            1.0
        };
    }

    // Touchpad requires the dedicated smoothing toggle.
    if input.source == InputSource::Touchpad {
        flags.touchpad = true;
        if !settings.touchpad_smoothing_enabled {
            return RouteDecision::pass(effective, PassReason::TouchpadSmoothingOff, input);
        }
        effective.speed_scale *= settings.touchpad_pixel_multiplier.max(0.01);
    }
    if input.source == InputSource::HighResWheel {
        flags.high_res = true;
    }

    // Quick scroll modifier and the fixed precision modifier (Alt).
    if input.axis == Axis::Vertical && !flags.zoom {
        if quick_active {
            flags.quick_scroll = true;
            effective.speed_scale *= settings.quick_scroll_multiplier.max(0.05);
        } else if mods.alt && !mods.ctrl && !mods.shift {
            // Alt is the precision modifier; Alt passthrough was handled above.
            flags.precise_scroll = true;
            effective.speed_scale *= settings.precise_scroll_multiplier.max(0.01);
        }
    }

    // Screen-span normalization: scale travel with the target monitor height.
    // The WASM applies clamp(ctx+56, 0.85, 1.35) after the high-res soft-knee
    // and peels other speed factors separately; keep it as its own factor.
    if effective.screen_span_scale && input.monitor_height_px > 0.0 {
        let ref_height = 1080.0;
        effective.screen_span_factor = (input.monitor_height_px / ref_height).clamp(0.85, 1.35);
    }

    // Output mode / compatibility switches.
    if effective.wheel_output_mode == WheelOutputMode::Raw
        && !flags.zoom
        && !flags.shift_converted
        && !vertical_to_horizontal
    {
        return RouteDecision::pass(effective, PassReason::RawOutputMode, input);
    }
    if settings.is_discrete_wheel_app(input.process_name) {
        flags.discrete_wheel = true;
        effective.wheel_output_mode = WheelOutputMode::PreserveWholeNotches;
    }

    // Reduce motion / animation disabled → instant full travel.
    let reduce_motion = match settings.respect_reduce_motion {
        RespectReduceMotion::Always => true,
        RespectReduceMotion::Never => false,
        RespectReduceMotion::Auto => input.os_reduce_motion,
    };
    flags.reduced_motion = reduce_motion;
    effective.instant = !settings.animation_time_enabled || reduce_motion;

    // V3 native motion activation. Safety mode and legacy timing fall back to
    // the legacy engine everywhere, including profiles; Pulse falls back to
    // QuinticOut in legacy mode.
    let mode = effective.motion_mode;
    let v3_conditions = settings.engine_timing == EngineTiming::Windows
        && !settings.suspend_v3_motion
        && settings.animation_time_enabled
        && effective.wheel_output_mode == WheelOutputMode::SmoothPulses;
    effective.v3_active = v3_conditions && mode != MotionMode::Legacy && !effective.instant;
    // Output quantum. `suspend_v3_motion` / legacy timing force the old 12-unit
    // route even when Fine precision was selected (same as the real engine).
    effective.quantum = if settings.suspend_v3_motion
        || settings.engine_timing == EngineTiming::Legacy
        || effective.motion_options.precision != Precision::Unit
    {
        12
    } else {
        1
    };
    if effective.wheel_output_mode == WheelOutputMode::PreserveWholeNotches {
        effective.quantum = 120;
    }
    if !effective.v3_active {
        effective.motion_mode = MotionMode::Legacy;
        if effective.easing_mode == EasingMode::Pulse {
            effective.easing_mode = EasingMode::QuinticOut;
        }
    }

    // Effective delta handed to the engine: sign and touchpad pixel scaling.
    let mut delta = input.delta as f64 * sign;
    if input.source == InputSource::Touchpad {
        delta *= settings.touchpad_pixel_multiplier.max(0.01);
    }

    RouteDecision {
        capture: true,
        pass: None,
        axis,
        delta,
        process_name: input.process_name.to_owned(),
        source: input.source,
        effective,
        flags,
    }
}

fn overlay_profile(effective: &mut EffectiveConfig, profile: &ScrollProfile) {
    effective.step_size_px = profile.step_size_px;
    effective.animation_time_ms = profile.animation_time_ms;
    effective.max_velocity = profile.max_velocity;
    effective.acceleration_max = profile.acceleration_max;
    effective.tail_to_head_ratio = profile.tail_to_head_ratio;
    effective.animation_easing = profile.animation_easing;
    effective.easing_mode = profile.easing_mode;
    effective.motion_options = profile.motion_options.clone();
    effective.motion_mode = motion_mode_for(
        &profile.motion_options,
        profile.easing_mode,
        profile.animation_easing,
    );
    effective.shift_wheel_behavior = profile.shift_wheel_behavior;
    effective.wheel_output_mode = profile.wheel_output_mode;
    effective.reverse_wheel_direction = profile.reverse_wheel_direction;
    effective.horizontal_smoothness = profile.horizontal_smoothness;
    effective.coast_brake_on_reversal = profile.coast_brake_on_reversal;
    effective.max_speed_px_s = profile.max_speed_px_s;
    effective.high_res_soft_knee_boost = profile.high_res_soft_knee_boost;
    effective.high_res_grab_grace_ms = profile.high_res_grab_grace_ms;
}

fn motion_mode_for(
    motion: &MotionOptions,
    easing_mode: EasingMode,
    animation_easing: bool,
) -> MotionMode {
    if motion.adaptive {
        MotionMode::Adaptive
    } else if motion.physics {
        MotionMode::Physics
    } else if animation_easing && easing_mode == EasingMode::Pulse {
        MotionMode::Pulse
    } else {
        MotionMode::Legacy
    }
}

fn selected_profile<'a>(
    settings: &'a AppSettings,
    input: &RouteInput<'_>,
) -> Option<&'a ScrollProfile> {
    match resolve_profile_choice(settings, input.process_name, input.monitor_device_name) {
        ProfileChoice::Profile(p) => Some(p),
        _ => None,
    }
}

fn effective_profile_vertical_to_horizontal(
    settings: &AppSettings,
    _effective: &EffectiveConfig,
    input: &RouteInput<'_>,
) -> bool {
    selected_profile(settings, input)
        .map(|p| p.vertical_to_horizontal)
        .unwrap_or(false)
}

fn effective_profile_smooth_zoom(
    settings: &AppSettings,
    _effective: &EffectiveConfig,
    input: &RouteInput<'_>,
) -> bool {
    selected_profile(settings, input)
        .map(|p| p.smooth_zoom)
        .unwrap_or(settings.smooth_zoom)
}

fn effective_profile_zoom(
    settings: &AppSettings,
    _effective: &EffectiveConfig,
    input: &RouteInput<'_>,
) -> (bool, f64) {
    match selected_profile(settings, input) {
        Some(p) => (p.zoom_invert, p.zoom_sensitivity),
        None => (settings.zoom_invert, settings.zoom_sensitivity),
    }
}

/// Find the binding for a process/monitor as a display string, used by the
/// tray panel and app list.
pub fn app_assignment_label(
    settings: &AppSettings,
    process_name: &str,
    monitor: Option<&str>,
) -> String {
    let wanted = canonical_process_key(process_name);
    if let Some(monitor) = monitor {
        if let Some(binding) = settings.app_monitor_profiles.iter().find(|p| {
            canonical_process_key(&p.process_name) == wanted
                && p.device_name.eq_ignore_ascii_case(monitor)
        }) {
            return match binding.profile_id.as_str() {
                PROFILE_DISABLED => "Disabled (pass-through)".to_owned(),
                id => settings
                    .profile_by_id(id)
                    .map(|p| p.name.clone())
                    .unwrap_or_else(|| "Unknown profile".to_owned()),
            };
        }
    }
    match settings.app_profile_entry(process_name) {
        Some(PROFILE_DISABLED) => "Disabled (pass-through)".to_owned(),
        Some(id) => settings
            .profile_by_id(id)
            .map(|p| p.name.clone())
            .unwrap_or_else(|| "Unknown profile".to_owned()),
        None => "Default".to_owned(),
    }
}

/// Normalize canonical app monitor binding keys for UI lists.
pub fn app_monitor_key(process_name: &str, device_name: &str) -> String {
    format!("{}|{}", canonical_process_key(process_name), device_name)
}

/// Set (or clear) an app+monitor binding.
pub fn set_app_monitor_profile(
    settings: &mut AppSettings,
    process_name: &str,
    device_name: &str,
    friendly_name: &str,
    profile_id: &str,
) {
    let process = canonical_process_key(process_name);
    if process.is_empty() || device_name.trim().is_empty() {
        return;
    }
    let existing = settings.app_monitor_profiles.iter_mut().find(|p| {
        canonical_process_key(&p.process_name) == process
            && p.device_name.eq_ignore_ascii_case(device_name)
    });
    if let Some(binding) = existing {
        binding.profile_id = profile_id.to_owned();
        binding.friendly_name = friendly_name.to_owned();
    } else {
        settings
            .app_monitor_profiles
            .push(crate::settings::AppMonitorProfile {
                process_name: process,
                device_name: device_name.to_owned(),
                friendly_name: friendly_name.to_owned(),
                profile_id: profile_id.to_owned(),
            });
    }
    if !device_name.eq_ignore_ascii_case(ALL_MONITORS) && device_name != DEFAULT_PROFILE_ID {
        // Keep the friendly name fresh if the monitor is already known.
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{AppMonitorProfile, DeviceProfile, MonitorProfile, ScrollProfile};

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

    #[test]
    fn plain_wheel_captures_and_v3_activates_for_pulse() {
        let s = settings_with_v3();
        let d = resolve_route(&s, &base_input());
        assert!(d.capture);
        assert_eq!(d.axis, Axis::Vertical);
        assert_eq!(d.delta, 120.0);
        assert!(d.effective.v3_active);
        assert_eq!(d.effective.motion_mode, MotionMode::Pulse);
    }

    #[test]
    fn built_in_default_feel_routes_as_physics_with_fine_output() {
        // The single default is Physics + Fine: the V3 state machine runs with
        // q=1 and a 260 ms settle.
        let s = AppSettings::default();
        let d = resolve_route(&s, &base_input());
        assert!(d.capture);
        assert_eq!(d.axis, Axis::Vertical);
        assert_eq!(d.delta, 120.0);
        assert!(d.effective.v3_active);
        assert_eq!(d.effective.motion_mode, MotionMode::Physics);
        assert!(d.effective.motion_options.physics);
        assert_eq!(d.effective.easing_mode, EasingMode::QuinticOut);
        assert_eq!(d.effective.quantum, 1);
        assert_eq!(d.effective.step_size_px, 144.0);
        assert_eq!(d.effective.animation_time_ms, 260.0);
        assert_eq!(d.effective.max_velocity, 20.0);
        assert_eq!(d.effective.acceleration_max, 4.0);
        // Horizontal smoothing is on by default too.
        let mut horizontal = base_input();
        horizontal.axis = Axis::Horizontal;
        assert!(resolve_route(&s, &horizontal).capture);
    }

    #[test]
    fn wechat_uses_the_builtin_physics_default() {
        // The v3 native pass-through was reverted (it did not fix the 公众号
        // list and felt worse than Physics elsewhere); WeChat is back on the
        // built-in Physics feel like every other app.
        let s = AppSettings::default();
        let mut input = base_input();
        input.process_name = "weixin.exe";
        let d = resolve_route(&s, &input);
        assert!(d.capture);
        assert_eq!(d.pass, None);
        assert!(d.effective.v3_active);
        assert_eq!(d.effective.motion_mode, MotionMode::Physics);
        assert_eq!(d.effective.quantum, 1);
        assert_eq!(d.effective.animation_time_ms, 260.0);
        assert_eq!(d.effective.acceleration_max, 4.0);

        // A user can still opt WeChat out explicitly in Apps.
        let mut s = AppSettings::default();
        s.set_app_profile("weixin", PROFILE_DISABLED);
        let d = resolve_route(&s, &input);
        assert!(!d.capture);
        assert_eq!(d.pass, Some(PassReason::AppProfileDisabled));
    }

    #[test]
    fn kill_switch_and_game_mode_pass_through() {
        let mut s = settings_with_v3();
        s.enabled = false;
        let d = resolve_route(&s, &base_input());
        assert!(!d.capture);
        assert_eq!(d.pass, Some(PassReason::Disabled));

        let mut s = settings_with_v3();
        s.game_mode_known_apps = vec!["CHROME.EXE".into()];
        let d = resolve_route(&s, &base_input());
        assert!(!d.capture);
        assert_eq!(d.pass, Some(PassReason::GameMode));

        s.game_mode_enabled = false;
        assert!(resolve_route(&s, &base_input()).capture);
    }

    #[test]
    fn windows_native_apps_auto_disable_unless_forced() {
        let s = settings_with_v3();
        let mut input = base_input();
        input.target_windows_app = true;
        let d = resolve_route(&s, &input);
        assert!(!d.capture);
        assert_eq!(d.pass, Some(PassReason::WindowsNativeApp));

        let mut forced = s.clone();
        forced.force_enable_all_apps = true;
        assert!(resolve_route(&forced, &input).capture);
    }

    #[test]
    fn reverse_and_horizontal_invert_math() {
        let mut s = settings_with_v3();
        s.reverse_wheel_direction = true;
        let d = resolve_route(&s, &base_input());
        assert_eq!(d.delta, -120.0);

        let mut s = settings_with_v3();
        s.horizontal_invert = true;
        s.horizontal_smoothness = true;
        let mut input = base_input();
        input.axis = Axis::Horizontal;
        let d = resolve_route(&s, &input);
        assert!(d.capture);
        assert_eq!(d.delta, -120.0);
    }

    #[test]
    fn physical_horizontal_reverse_and_horizontal_invert_compose() {
        let mut input = base_input();
        input.axis = Axis::Horizontal;

        // Default (reverse=false, horizontal_invert=false) is unchanged.
        let s = settings_with_v3();
        let d = resolve_route(&s, &input);
        assert!(d.capture);
        assert_eq!(d.axis, Axis::Horizontal);
        assert_eq!(d.delta, 120.0);
        assert!(!d.effective.reverse_wheel_direction);

        // Global reverse flips physical horizontal input.
        let mut s = settings_with_v3();
        s.reverse_wheel_direction = true;
        let d = resolve_route(&s, &input);
        assert!(d.capture);
        assert_eq!(d.delta, -120.0);

        // horizontal_invert alone flips it too.
        let mut s = settings_with_v3();
        s.horizontal_invert = true;
        let d = resolve_route(&s, &input);
        assert!(d.capture);
        assert_eq!(d.delta, -120.0);

        // reverse + horizontal_invert compose (double flip -> original sign).
        let mut s = settings_with_v3();
        s.reverse_wheel_direction = true;
        s.horizontal_invert = true;
        let d = resolve_route(&s, &input);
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
        let d = resolve_route(&s, &input);
        assert!(d.capture);
        assert_eq!(d.axis, Axis::Horizontal);
        assert_eq!(d.delta, -120.0);
        assert!(d.flags.shift_converted);

        s.reverse_wheel_direction = true;
        let d = resolve_route(&s, &input);
        assert_eq!(d.delta, 120.0);

        s.horizontal_invert = true;
        let d = resolve_route(&s, &input);
        assert_eq!(d.delta, -120.0);
    }

    #[test]
    fn shift_preserve_keeps_vertical_smooth() {
        let s = settings_with_v3();
        let mut input = base_input();
        input.modifiers.shift = true;
        let d = resolve_route(&s, &input);
        assert!(d.capture);
        assert_eq!(d.axis, Axis::Vertical);
        assert_eq!(d.delta, 120.0);
    }

    #[test]
    fn ctrl_zoom_requires_smooth_zoom_and_no_passthrough() {
        let mut s = settings_with_v3();
        let mut input = base_input();
        input.modifiers.ctrl = true;
        let d = resolve_route(&s, &input);
        assert!(!d.capture);
        assert_eq!(d.pass, Some(PassReason::ZoomDisabled));

        s.smooth_zoom = true;
        let d = resolve_route(&s, &input);
        assert!(d.capture);
        assert!(d.flags.zoom);
        assert_eq!(d.delta, 120.0);

        s.zoom_invert = true;
        s.zoom_sensitivity = 2.0;
        let d = resolve_route(&s, &input);
        assert_eq!(d.delta, -120.0);
        assert_eq!(d.effective.speed_scale, 2.0);

        s.modifier_passthrough.ctrl = true;
        let d = resolve_route(&s, &input);
        assert!(!d.capture);
        assert_eq!(d.pass, Some(PassReason::CtrlPassthrough));

        // Ctrl+Shift is never treated as isolated zoom.
        s.modifier_passthrough.ctrl = false;
        input.modifiers.shift = true;
        let d = resolve_route(&s, &input);
        assert!(!d.capture);
    }

    #[test]
    fn alt_is_precision_unless_passthrough_or_quick_modifier() {
        let mut s = settings_with_v3();
        let mut input = base_input();
        input.modifiers.alt = true;
        let d = resolve_route(&s, &input);
        assert!(d.capture);
        assert!(d.flags.precise_scroll);
        assert!((d.effective.speed_scale - 0.35).abs() < 1e-9);

        s.modifier_passthrough.alt = true;
        let d = resolve_route(&s, &input);
        assert!(!d.capture);
        assert_eq!(d.pass, Some(PassReason::AltPassthrough));

        s.modifier_passthrough.alt = false;
        s.quick_scroll_modifier = QuickScrollModifier::Alt;
        s.quick_scroll_multiplier = 2.5;
        let d = resolve_route(&s, &input);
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
        let d = resolve_route(&s, &input);
        assert!(!d.capture);
        assert_eq!(d.pass, Some(PassReason::HorizontalSmoothingOff));

        // Reverse direction does not bypass the horizontal-smoothing gate.
        s.reverse_wheel_direction = true;
        let d = resolve_route(&s, &input);
        assert!(!d.capture);
        assert_eq!(d.pass, Some(PassReason::HorizontalSmoothingOff));

        s.horizontal_smoothness = true;
        let d = resolve_route(&s, &input);
        assert!(d.capture);
    }

    #[test]
    fn touchpad_requires_toggle_and_applies_pixel_multiplier() {
        let mut s = settings_with_v3();
        let mut input = base_input();
        input.source = InputSource::Touchpad;
        input.delta = 24;
        let d = resolve_route(&s, &input);
        assert!(!d.capture);
        assert_eq!(d.pass, Some(PassReason::TouchpadSmoothingOff));

        s.touchpad_smoothing_enabled = true;
        s.touchpad_pixel_multiplier = 1.5;
        let d = resolve_route(&s, &input);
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
        });
        s.set_app_profile("chrome.exe", "p_app");

        let d = resolve_route(&s, &base_input());
        assert_eq!(d.effective.step_size_px, 200.0);

        set_app_monitor_profile(&mut s, "chrome.exe", r"\\.\DISPLAY1", "Primary", "p_appmon");
        let d = resolve_route(&s, &base_input());
        assert_eq!(d.effective.step_size_px, 400.0);

        // App disabled wins over monitor profile.
        s.set_app_profile("chrome.exe", PROFILE_DISABLED);
        s.app_monitor_profiles.clear();
        let d = resolve_route(&s, &base_input());
        assert!(!d.capture);
        assert_eq!(d.pass, Some(PassReason::AppProfileDisabled));

        // A monitor profile still applies to a different process.
        let mut input = base_input();
        input.process_name = "notepad.exe";
        input.target_windows_app = false;
        let d = resolve_route(&s, &input);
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
        let d = resolve_route(&s, &base_input());
        assert!(d.capture);
        assert_eq!(d.effective.step_size_px, 250.0);
        assert_eq!(d.effective.speed_scale, 1.5);
        assert_eq!(d.delta, -120.0);

        s.device_profiles[0].enabled = Some(false);
        let d = resolve_route(&s, &base_input());
        assert!(!d.capture);
        assert_eq!(d.pass, Some(PassReason::DeviceBypass));

        s.device_profiles[0].enabled = Some(true);
        s.enabled = false;
        let d = resolve_route(&s, &base_input());
        assert!(d.capture, "force-enabled device overrides global switch");
    }

    #[test]
    fn safety_mode_and_legacy_timing_fall_back_to_legacy_quintic() {
        let mut s = settings_with_v3();
        s.suspend_v3_motion = true;
        let d = resolve_route(&s, &base_input());
        assert!(d.capture);
        assert!(!d.effective.v3_active);
        assert_eq!(d.effective.motion_mode, MotionMode::Legacy);
        assert_eq!(d.effective.easing_mode, EasingMode::QuinticOut);

        let mut s = settings_with_v3();
        s.engine_timing = EngineTiming::Legacy;
        s.motion_options.physics = true;
        let d = resolve_route(&s, &base_input());
        assert!(!d.effective.v3_active);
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
        let d = resolve_route(&s, &base_input());
        assert!(d.effective.v3_active);
        assert_eq!(d.effective.motion_mode, MotionMode::Physics);
    }

    #[test]
    fn reduce_motion_and_animation_toggle_make_instant() {
        let mut s = settings_with_v3();
        let mut input = base_input();
        input.os_reduce_motion = true;
        let d = resolve_route(&s, &input);
        assert!(d.capture);
        assert!(d.effective.instant);
        assert!(!d.effective.v3_active);
        assert!(!d.flags.reduced_motion || d.effective.instant);

        s.respect_reduce_motion = RespectReduceMotion::Never;
        let d = resolve_route(&s, &input);
        assert!(!d.effective.instant);
        assert!(d.effective.v3_active);

        s.animation_time_enabled = false;
        let d = resolve_route(&s, &input);
        assert!(d.effective.instant);
        assert!(!d.effective.v3_active);
    }

    #[test]
    fn raw_output_mode_passes_unless_conversion_active() {
        let mut s = settings_with_v3();
        s.wheel_output_mode = WheelOutputMode::Raw;
        let d = resolve_route(&s, &base_input());
        assert!(!d.capture);
        assert_eq!(d.pass, Some(PassReason::RawOutputMode));

        s.vertical_to_horizontal_apps = vec!["chrome.exe".into()];
        let d = resolve_route(&s, &base_input());
        assert!(d.capture);
        assert_eq!(d.axis, Axis::Horizontal);
        assert_eq!(d.delta, -120.0);
    }

    #[test]
    fn discrete_wheel_app_gets_whole_notch_output() {
        let mut s = settings_with_v3();
        s.discrete_wheel_apps = vec!["reaper.exe".into()];
        let mut input = base_input();
        input.process_name = "reaper.exe";
        let d = resolve_route(&s, &input);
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
        let d = resolve_route(&s, &input);
        assert!(!d.capture);
        assert_eq!(d.pass, Some(PassReason::TargetElevated));

        let mut input = base_input();
        input.own_window = true;
        let d = resolve_route(&s, &input);
        assert!(!d.capture);
        assert_eq!(d.pass, Some(PassReason::OwnWindow));
    }

    #[test]
    fn screen_span_scale_and_span_bounds() {
        let mut s = settings_with_v3();
        s.screen_span_scale = true;
        let mut input = base_input();
        input.monitor_height_px = 2160.0;
        let d = resolve_route(&s, &input);
        assert!((d.effective.screen_span_factor - 1.35).abs() < 1e-9);
        assert_eq!(d.effective.speed_scale, 1.0);
        input.monitor_height_px = 4000.0;
        let d = resolve_route(&s, &input);
        assert!((d.effective.screen_span_factor - 1.35).abs() < 1e-9);
        input.monitor_height_px = 500.0;
        let d = resolve_route(&s, &input);
        assert!((d.effective.screen_span_factor - 0.85).abs() < 1e-9);
        // 1200/1080 = 1.111... stays inside the clamp and is applied linearly.
        input.monitor_height_px = 1200.0;
        let d = resolve_route(&s, &input);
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
        let d = resolve_route(&s, &base_input());
        assert!(d.capture);
        assert_eq!(d.axis, Axis::Vertical);
        assert_eq!(d.delta, -120.0);
        assert!(d.effective.reverse_wheel_direction);
        assert!(!d.effective.horizontal_smoothness);

        // Physical horizontal wheel: profile horizontal_smoothness=false acts
        // like the global switch and passes the event through raw.
        let mut horizontal = base_input();
        horizontal.axis = Axis::Horizontal;
        let d = resolve_route(&s, &horizontal);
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
        let d = resolve_route(&on, &horizontal);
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
        let d = resolve_route(&shift_settings, &shift);
        assert!(d.capture);
        assert_eq!(d.axis, Axis::Horizontal);
        assert!(d.flags.shift_converted);
        assert_eq!(d.delta, 120.0);

        // Profile reverse also flips physical horizontal input, and composes
        // with the global horizontal invert.
        let d = resolve_route(&shift_settings, &horizontal);
        assert!(d.capture);
        assert_eq!(d.axis, Axis::Horizontal);
        assert_eq!(d.delta, -120.0);
        assert!(d.effective.reverse_wheel_direction);
        let mut invert_settings = shift_settings.clone();
        invert_settings.horizontal_invert = true;
        let d = resolve_route(&invert_settings, &horizontal);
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
        let d = resolve_route(&s, &base_input());
        assert_eq!(d.delta, 120.0);
        assert!(!d.effective.reverse_wheel_direction);
        let mut horizontal = base_input();
        horizontal.axis = Axis::Horizontal;
        let d = resolve_route(&s, &horizontal);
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
        let d = resolve_route(&device_rev, &horizontal);
        assert!(d.capture);
        assert_eq!(d.delta, -120.0);

        // Without a matching device, the profile overrides the global switch.
        let mut unknown_device = base_input();
        unknown_device.device_key = None;
        let d = resolve_route(&s, &unknown_device);
        assert_eq!(d.delta, -120.0);
        assert!(d.effective.reverse_wheel_direction);
        let mut horizontal_global = base_input();
        horizontal_global.device_key = None;
        horizontal_global.axis = Axis::Horizontal;
        let d = resolve_route(&s, &horizontal_global);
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
        let d = resolve_route(&s, &ctrl);
        assert!(d.capture);
        assert!(d.flags.zoom);
        assert!(!d.flags.quick_scroll);
        assert!((d.effective.speed_scale - 2.0).abs() < 1e-9);

        s.modifier_passthrough.ctrl = true;
        let d = resolve_route(&s, &ctrl);
        assert!(!d.capture);
        assert_eq!(d.pass, Some(PassReason::CtrlPassthrough));

        let mut alt = base_input();
        alt.modifiers.alt = true;
        s.modifier_passthrough.alt = true;
        let d = resolve_route(&s, &alt);
        assert!(!d.capture);
        assert_eq!(d.pass, Some(PassReason::AltPassthrough));
        s.modifier_passthrough.alt = false;
        let d = resolve_route(&s, &alt);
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
        let d = resolve_route(&s, &ctrl);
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
        let d = resolve_route(&s, &ctrl_alt);
        assert!(!d.capture);
        assert_eq!(d.pass, Some(PassReason::CtrlPassthrough));

        // quick = Alt: Alt+Wheel applies quick even when Alt passthrough is on.
        let mut s = settings_with_v3();
        s.quick_scroll_modifier = QuickScrollModifier::Alt;
        s.quick_scroll_multiplier = 4.0;
        s.modifier_passthrough.alt = true;
        let d = resolve_route(&s, &alt);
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
        let d = resolve_route(&s, &shift);
        assert!(d.capture);
        assert!(d.flags.quick_scroll);
        assert!(!d.flags.precise_scroll);
        assert_eq!(d.axis, Axis::Vertical);
        assert!((d.effective.speed_scale - 5.0).abs() < 1e-9);
        // With ConvertToHorizontal, the conversion still applies alongside quick.
        s.shift_wheel_behavior = ShiftWheelBehavior::ConvertToHorizontal;
        let d = resolve_route(&s, &shift);
        assert!(d.capture);
        assert!(d.flags.shift_converted);
        assert!(d.flags.quick_scroll);
        assert_eq!(d.axis, Axis::Horizontal);
        assert_eq!(d.delta, -120.0);
        assert!((d.effective.speed_scale - 5.0).abs() < 1e-9);

        // quick = Ctrl+Alt: applies on Ctrl+Alt even with both passthroughs on
        // and smooth zoom enabled.
        let mut s = settings_with_v3();
        s.quick_scroll_modifier = QuickScrollModifier::CtrlAlt;
        s.quick_scroll_multiplier = 6.0;
        s.smooth_zoom = true;
        s.modifier_passthrough.ctrl = true;
        s.modifier_passthrough.alt = true;
        let d = resolve_route(&s, &ctrl_alt);
        assert!(d.capture);
        assert!(d.flags.quick_scroll);
        assert!(!d.flags.zoom);
        assert!(!d.flags.precise_scroll);
        assert_eq!(d.delta, 120.0);
        assert!((d.effective.speed_scale - 6.0).abs() < 1e-9);
        // Ctrl alone is not the Ctrl+Alt chord: passthrough still applies.
        let d = resolve_route(&s, &ctrl);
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
        });
        s.set_app_profile("chrome.exe", "p_app");
        // App+monitor binding points at a deleted profile: fall through to the
        // valid app binding instead of jumping to Global.
        s.app_monitor_profiles.push(AppMonitorProfile {
            process_name: "chrome.exe".into(),
            device_name: r"\\.\DISPLAY1".into(),
            friendly_name: "Primary".into(),
            profile_id: "deleted".into(),
        });
        let d = resolve_route(&s, &base_input());
        assert!(d.capture);
        assert_eq!(d.effective.profile_id.as_deref(), Some("p_app"));
        assert_eq!(d.effective.step_size_px, 200.0);

        // No app binding: fall through to the valid monitor binding.
        s.remove_app_profile("chrome.exe");
        let d = resolve_route(&s, &base_input());
        assert_eq!(d.effective.profile_id.as_deref(), Some("p_mon"));
        assert_eq!(d.effective.step_size_px, 300.0);

        // Monitor binding also points at a deleted profile: Global.
        s.monitor_profiles[0].profile_id = "deleted".into();
        let d = resolve_route(&s, &base_input());
        assert!(d.capture);
        assert_eq!(d.effective.profile_id, None);
        assert_eq!(d.effective.step_size_px, 144.0);

        // A valid app+monitor binding still outranks the app-level binding.
        s.monitor_profiles[0].profile_id = "p_mon".into();
        s.app_monitor_profiles[0].profile_id = "p_appmon".into();
        s.set_app_profile("chrome.exe", "p_app");
        let d = resolve_route(&s, &base_input());
        assert_eq!(d.effective.profile_id.as_deref(), Some("p_appmon"));
        assert_eq!(d.effective.step_size_px, 400.0);
    }

    #[test]
    fn monitor_only_disabled_binding_passes_through() {
        let mut s = settings_with_v3();
        s.monitor_profiles.push(MonitorProfile {
            device_name: r"\\.\DISPLAY1".into(),
            friendly_name: "Primary".into(),
            profile_id: PROFILE_DISABLED.into(),
        });
        let d = resolve_route(&s, &base_input());
        assert!(!d.capture);
        assert_eq!(d.pass, Some(PassReason::ProfileDisabled));
        assert_eq!(
            profile_label(&s, "chrome.exe", r"\\.\DISPLAY1"),
            "Disabled (pass-through)"
        );

        // A monitor binding on a different monitor does not disable DISPLAY1.
        let mut other = base_input();
        other.monitor_device_name = r"\\.\DISPLAY2";
        assert!(resolve_route(&s, &other).capture);

        // A valid app binding outranks the monitor-only disabled binding.
        let mut p = ScrollProfile::default();
        p.id = "p_app".into();
        p.name = "App".into();
        p.step_size_px = 200.0;
        p.horizontal_smoothness = true;
        s.profiles.push(p);
        s.set_app_profile("chrome.exe", "p_app");
        let d = resolve_route(&s, &base_input());
        assert!(d.capture);
        assert_eq!(d.effective.profile_id.as_deref(), Some("p_app"));
        assert_eq!(d.effective.step_size_px, 200.0);

        // Device force-enabled overrides the disabled monitor binding.
        s.remove_app_profile("chrome.exe");
        s.device_profiles.push(DeviceProfile {
            device_key: "vid_046d&pid_c52b".into(),
            name: "Mouse".into(),
            enabled: Some(true),
            ..DeviceProfile::default()
        });
        let d = resolve_route(&s, &base_input());
        assert!(d.capture);
        assert_eq!(d.effective.profile_id, None);
        assert_eq!(d.effective.step_size_px, 144.0);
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
            process_name: "Chrome.EXE".into(),
            device_name: r"\\.\DISPLAY1".into(),
            friendly_name: "Primary".into(),
            profile_id: PROFILE_DISABLED.into(),
        });
        let d = resolve_route(&s, &base_input());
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
        let d = resolve_route(&s, &base_input());
        assert!(d.capture);
        assert_eq!(d.effective.profile_id, None);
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
        let d = resolve_route(&disabled, &base_input());
        assert!(d.capture, "forced device overrides global kill switch");
        assert_eq!(d.effective.step_size_px, 250.0);

        let mut excluded = s.clone();
        excluded.excluded_apps = vec!["chrome.exe".into()];
        assert!(
            resolve_route(&excluded, &base_input()).capture,
            "forced device overrides exclusions"
        );

        let mut windows_app = base_input();
        windows_app.target_windows_app = true;
        assert!(
            resolve_route(&s, &windows_app).capture,
            "forced device overrides auto-disable Windows apps"
        );
        let mut unforced = s.clone();
        unforced.device_profiles.clear();
        assert_eq!(
            resolve_route(&unforced, &windows_app).pass,
            Some(PassReason::WindowsNativeApp)
        );

        let mut app_disabled = s.clone();
        app_disabled.set_app_profile("chrome.exe", PROFILE_DISABLED);
        let d = resolve_route(&app_disabled, &base_input());
        assert!(d.capture, "forced device overrides a disabled app binding");
        assert_eq!(d.effective.profile_id, None);

        let mut monitor_disabled = s.clone();
        monitor_disabled.monitor_profiles.push(MonitorProfile {
            device_name: r"\\.\DISPLAY1".into(),
            friendly_name: "Primary".into(),
            profile_id: PROFILE_DISABLED.into(),
        });
        assert!(resolve_route(&monitor_disabled, &base_input()).capture);

        let mut app_monitor_disabled = s.clone();
        app_monitor_disabled
            .app_monitor_profiles
            .push(AppMonitorProfile {
                process_name: "chrome.exe".into(),
                device_name: r"\\.\DISPLAY1".into(),
                friendly_name: "Primary".into(),
                profile_id: PROFILE_DISABLED.into(),
            });
        assert!(resolve_route(&app_monitor_disabled, &base_input()).capture);

        // Game mode still wins over force-enable (raw input in known games).
        let mut game = s.clone();
        game.game_mode_known_apps = vec!["chrome.exe".into()];
        let d = resolve_route(&game, &base_input());
        assert!(!d.capture);
        assert_eq!(d.pass, Some(PassReason::GameMode));

        // Elevated targets and SmoothScroll's own windows also still pass.
        let mut elevated = base_input();
        elevated.target_elevated = true;
        assert_eq!(
            resolve_route(&s, &elevated).pass,
            Some(PassReason::TargetElevated)
        );
        let mut own = base_input();
        own.own_window = true;
        assert_eq!(resolve_route(&s, &own).pass, Some(PassReason::OwnWindow));

        // Device enabled:false bypasses raw even when smoothing is enabled.
        let mut bypass = s.clone();
        bypass.device_profiles[0].enabled = Some(false);
        let d = resolve_route(&bypass, &base_input());
        assert!(!d.capture);
        assert_eq!(d.pass, Some(PassReason::DeviceBypass));
    }
}
