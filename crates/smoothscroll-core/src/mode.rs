//! Neutral routing/engine vocabulary and the single resolved engine
//! configuration.
//!
//! Raw user settings live in [`crate::settings`]. `routing` overlays the
//! selected profile/device and input context onto [`EffectiveConfig`], then
//! calls [`EffectiveConfig::resolve`] once; `engine` consumes the resolved
//! [`EngineMode`]/[`OutputPolicy`] without re-deriving motion mode, V3
//! activation, whole-notch or quantum rules. The vocabulary lives here (not in
//! `routing`) so the engine does not depend on routing; `routing` re-exports it
//! for existing callers.

use crate::settings::{
    AppSettings, EasingMode, EngineTiming, MotionMode, MotionOptions, Precision, ScrollProfile,
    ShiftWheelBehavior, WheelOutputMode,
};

/// Primitive [`MotionOptions`] flags consumed by [`EffectiveConfig::resolve`].
///
/// Extracted from the raw options instead of cloning [`MotionOptions`]: the
/// nested `extra` unknown-field map is never read by `resolve` or the engine,
/// and deep-cloning its `serde_json::Value`s on every wheel event was a
/// measurable per-event allocation (`14 allocs / 2 884 B` for one
/// forward-compatible nested field in both global settings and a profile).
/// All fields are `Copy`, so building/overlaying an `EffectiveConfig` performs
/// no heap allocation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct MotionFlags {
    precision: Precision,
    physics: bool,
    adaptive: bool,
    detent_cadence: bool,
    flick_momentum: bool,
}

impl From<&MotionOptions> for MotionFlags {
    fn from(motion: &MotionOptions) -> Self {
        Self {
            precision: motion.precision,
            physics: motion.physics,
            adaptive: motion.adaptive,
            detent_cadence: motion.detent_cadence,
            flick_momentum: motion.flick_momentum,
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

/// How the engine moves the scroll position for one event stream.
///
/// This is the single resolved dispatch value: every legacy-fallback,
/// whole-notch and V3 rule has already been applied when it is produced, so
/// the engine never rewrites its effective configuration per event.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum EngineMode {
    /// Legacy additive easing segments (`Legacy` / `Pulse` fallback).
    #[default]
    Legacy,
    /// V3 native Pulse easing segments.
    Pulse,
    /// V3 Physics integrator (`PhysState`).
    Physics,
    /// V3 Adaptive: Pulse until rolling/high-res, then Physics.
    Adaptive,
    /// `PreserveWholeNotches` compatibility output: legacy segment path with
    /// 120-unit notches and no acceleration/V3.
    WholeNotch,
}

impl EngineMode {
    /// True when the V3 native motion path is active for this mode.
    pub fn is_v3(self) -> bool {
        matches!(
            self,
            EngineMode::Pulse | EngineMode::Physics | EngineMode::Adaptive
        )
    }

    /// The user-facing motion mode projection (diagnostics/trace).
    pub fn motion_mode(self) -> MotionMode {
        match self {
            EngineMode::Legacy | EngineMode::WholeNotch => MotionMode::Legacy,
            EngineMode::Pulse => MotionMode::Pulse,
            EngineMode::Physics => MotionMode::Physics,
            EngineMode::Adaptive => MotionMode::Adaptive,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            EngineMode::Legacy => "legacy",
            EngineMode::Pulse => "pulse",
            EngineMode::Physics => "physics",
            EngineMode::Adaptive => "adaptive",
            EngineMode::WholeNotch => "whole-notch",
        }
    }
}

/// Resolved output rules that have no dedicated compatibility field on
/// [`EffectiveConfig`]. `quantum` and `instant` are resolved alongside these
/// and stay direct fields because the app reads them for tracing.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct OutputPolicy {
    /// Emit only whole 120-unit notches and round each event to whole notches.
    /// Always true exactly when `engine_mode == EngineMode::WholeNotch`.
    pub whole_notch: bool,
    /// Whole-notch compatibility output disables legacy acceleration.
    pub skip_legacy_accel: bool,
    /// Use the measured f59 detent-cadence/physics acceleration estimator
    /// (and the physics high-res overflow threshold).
    pub physics_like: bool,
    /// Flick momentum may be armed (Physics/Adaptive, non-high-res input).
    pub flick_momentum: bool,
    /// The raw precision setting is `Legacy`, which keeps the high-res
    /// grace-drain quantizer carry (independent of the resolved quantum).
    pub precision_legacy: bool,
}

/// Fully resolved configuration for one captured wheel event. Profile/device
/// overlays are already applied and [`EffectiveConfig::resolve`] has collapsed
/// motion mode, V3 activation, whole-notch and quantum rules into
/// `engine_mode`/`output`/`quantum`/`instant`.
#[derive(Clone, Debug, PartialEq)]
pub struct EffectiveConfig {
    pub step_size_px: f64,
    pub animation_time_ms: f64,
    pub max_velocity: f64,
    pub acceleration_max: f64,
    pub tail_to_head_ratio: f64,
    /// Normalised easing used by segment (non-Physics) modes.
    pub animation_easing: bool,
    /// Normalised easing for segment (non-Physics) modes.
    pub easing_mode: EasingMode,
    /// Copy of the overlaid motion flags consumed by [`Self::resolve`] (see
    /// [`MotionFlags`]); the engine reads the resolved `engine_mode`/`output`
    /// fields instead. Unknown `motion_options.extra` fields are deliberately
    /// not carried here: they are persisted on `AppSettings`/`ScrollProfile`
    /// and are not consumed by routing or the engine.
    motion: MotionFlags,
    /// User-facing projection of `engine_mode` (diagnostics/trace).
    pub motion_mode: MotionMode,
    /// Single resolved engine dispatch value.
    pub engine_mode: EngineMode,
    /// Resolved output rules.
    pub output: OutputPolicy,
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
    /// Multiplies target travel: quick/precise scroll, zoom sensitivity and
    /// device speed multiplier are folded in here.
    pub speed_scale: f64,
    /// Screen-span normalization factor: `clamp(monitor_height_px / 1080,
    /// 0.85, 1.35)` when enabled, otherwise 1.0. Kept separate from
    /// `speed_scale` because the WASM applies it after the high-res soft-knee
    /// factor (target = base * accel * soft_knee * screen_span * speed).
    pub screen_span_factor: f64,
    /// Overlaid smooth-zoom switch (device has no zoom fields; app/monitor
    /// profile > global).
    pub smooth_zoom: bool,
    /// Overlaid zoom direction inversion (profile > global).
    pub zoom_invert: bool,
    /// Overlaid zoom sensitivity multiplier (profile > global).
    pub zoom_sensitivity: f64,
    /// Overlaid profile vertical-to-horizontal conversion flag. The global
    /// app list is OR-ed in by routing.
    pub vertical_to_horizontal: bool,
    /// Output quantization quantum: 1 (Fine), 12 (Legacy/V3), 120 (whole notches).
    pub quantum: u32,
    /// Emit the total travel immediately (reduce motion / animation disabled).
    pub instant: bool,
}

impl EffectiveConfig {
    /// Base configuration from global settings. Routing overlays the selected
    /// profile/device and then calls [`Self::resolve`] once.
    pub(crate) fn base_from_settings(settings: &AppSettings) -> Self {
        Self {
            step_size_px: settings.step_size_px,
            animation_time_ms: settings.animation_time_ms,
            max_velocity: settings.max_velocity,
            acceleration_max: settings.acceleration_max,
            tail_to_head_ratio: settings.tail_to_head_ratio,
            animation_easing: settings.animation_easing,
            easing_mode: settings.easing_mode,
            motion: MotionFlags::from(&settings.motion_options),
            motion_mode: MotionMode::Legacy,
            engine_mode: EngineMode::Legacy,
            output: OutputPolicy::default(),
            shift_wheel_behavior: settings.shift_wheel_behavior,
            wheel_output_mode: settings.wheel_output_mode,
            reverse_wheel_direction: settings.reverse_wheel_direction,
            horizontal_smoothness: settings.horizontal_smoothness,
            coast_brake_on_reversal: settings.coast_brake_on_reversal,
            max_speed_px_s: settings.max_speed_px_s,
            high_res_soft_knee_boost: settings.high_res_soft_knee_boost,
            high_res_grab_grace_ms: settings.high_res_grab_grace_ms,
            screen_span_scale: settings.screen_span_scale,
            speed_scale: 1.0,
            screen_span_factor: 1.0,
            smooth_zoom: settings.smooth_zoom,
            zoom_invert: settings.zoom_invert,
            zoom_sensitivity: settings.zoom_sensitivity,
            vertical_to_horizontal: false,
            quantum: 12,
            instant: false,
        }
    }

    /// Apply a selected profile's scroll fields to the base configuration.
    /// Every profile field is overlaid here (including the zoom/vertical
    /// conversion fields) so routing never re-resolves precedence per event.
    pub(crate) fn overlay_profile(&mut self, profile: &ScrollProfile) {
        self.step_size_px = profile.step_size_px;
        self.animation_time_ms = profile.animation_time_ms;
        self.max_velocity = profile.max_velocity;
        self.acceleration_max = profile.acceleration_max;
        self.tail_to_head_ratio = profile.tail_to_head_ratio;
        self.animation_easing = profile.animation_easing;
        self.easing_mode = profile.easing_mode;
        self.motion = MotionFlags::from(&profile.motion_options);
        self.shift_wheel_behavior = profile.shift_wheel_behavior;
        self.wheel_output_mode = profile.wheel_output_mode;
        self.reverse_wheel_direction = profile.reverse_wheel_direction;
        self.horizontal_smoothness = profile.horizontal_smoothness;
        self.coast_brake_on_reversal = profile.coast_brake_on_reversal;
        self.max_speed_px_s = profile.max_speed_px_s;
        self.high_res_soft_knee_boost = profile.high_res_soft_knee_boost;
        self.high_res_grab_grace_ms = profile.high_res_grab_grace_ms;
        self.smooth_zoom = profile.smooth_zoom;
        self.zoom_invert = profile.zoom_invert;
        self.zoom_sensitivity = profile.zoom_sensitivity;
        self.vertical_to_horizontal = profile.vertical_to_horizontal;
    }

    /// Resolved configuration directly from settings with no profile/device or
    /// input context. Used by the engine/oracle tests and by direct engine
    /// users; the live input path resolves through `routing::resolve_route`.
    ///
    /// `instant` is intentionally not derived from `animation_time_enabled` /
    /// `respect_reduce_motion` here: the oracle compatibility vectors exercise
    /// those flags and expect the engine to ignore them (the real v1.41 WASM
    /// did); routing is the layer that maps them to instant output.
    pub fn from_settings(settings: &AppSettings) -> Self {
        let mut effective = Self::base_from_settings(settings);
        effective.resolve(settings, false);
        effective
    }

    /// Collapse the overlaid raw fields into the single resolved engine mode
    /// and output policy. `instant` is `!animation_time_enabled ||
    /// reduce_motion`, computed by routing from the input context.
    ///
    /// This is the only place motion mode, V3 activation, legacy fallback,
    /// whole-notch normalisation, output quantum and effective easing are
    /// derived; the engine just matches `engine_mode` and reads `output`.
    pub(crate) fn resolve(&mut self, settings: &AppSettings, instant: bool) {
        let motion = &self.motion;
        let mut easing = self.easing_mode;
        let mut animation_easing = self.animation_easing;
        let mut mode = if motion.adaptive {
            EngineMode::Adaptive
        } else if motion.physics {
            EngineMode::Physics
        } else if animation_easing && easing == EasingMode::Pulse {
            EngineMode::Pulse
        } else {
            EngineMode::Legacy
        };
        let whole_notch = self.wheel_output_mode == WheelOutputMode::PreserveWholeNotches;
        // V3 runs only on the Windows timing path, with animation time
        // enabled, SmoothPulses output and safety mode off.
        let v3_conditions = settings.engine_timing == EngineTiming::Windows
            && !settings.suspend_v3_motion
            && settings.animation_time_enabled
            && !instant
            && self.wheel_output_mode == WheelOutputMode::SmoothPulses;
        let v3 = v3_conditions && mode != EngineMode::Legacy;
        let mut quantum = if settings.suspend_v3_motion
            || settings.engine_timing == EngineTiming::Legacy
            || motion.precision != Precision::Unit
        {
            12
        } else {
            1
        };
        if whole_notch {
            quantum = 120;
        }
        let precision_legacy = motion.precision == Precision::Legacy;
        // Whole-notch compatibility output and the non-V3 Physics/Adaptive
        // fallback both force the legacy engine: QuinticOut, animation easing
        // on, no acceleration estimator/flick, and 12-unit output (or 120 for
        // whole notches). This was previously re-done in both routing and the
        // engine event handler.
        let legacy_fallback = !v3 && (motion.physics || motion.adaptive);
        if whole_notch || legacy_fallback {
            if !whole_notch {
                quantum = 12;
            }
            easing = EasingMode::QuinticOut;
            animation_easing = true;
            let resolved = if whole_notch {
                EngineMode::WholeNotch
            } else {
                EngineMode::Legacy
            };
            self.engine_mode = resolved;
            self.motion_mode = resolved.motion_mode();
            self.easing_mode = easing;
            self.animation_easing = animation_easing;
            self.quantum = quantum;
            self.instant = instant;
            self.output = OutputPolicy {
                whole_notch,
                skip_legacy_accel: whole_notch,
                physics_like: false,
                flick_momentum: false,
                precision_legacy,
            };
            return;
        }
        // Non-V3 Pulse falls back to Legacy easing. Other curves keep their
        // easing (and `animation_easing=false` remains linear) exactly like the
        // v1.41 engine.
        if !v3 {
            mode = EngineMode::Legacy;
            if easing == EasingMode::Pulse {
                easing = EasingMode::QuinticOut;
            }
        }
        self.engine_mode = mode;
        self.motion_mode = mode.motion_mode();
        self.easing_mode = easing;
        self.animation_easing = animation_easing;
        self.quantum = quantum;
        self.instant = instant;
        self.output = OutputPolicy {
            whole_notch: false,
            skip_legacy_accel: false,
            physics_like: motion.physics || motion.adaptive || motion.detent_cadence,
            flick_momentum: motion.flick_momentum && (motion.physics || motion.adaptive),
            precision_legacy,
        };
    }

    /// True when the V3 native motion path is active for this event.
    pub fn v3_active(&self) -> bool {
        self.engine_mode.is_v3()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::{MotionMode, Precision};

    fn settings() -> AppSettings {
        AppSettings::default()
    }

    #[test]
    fn physics_default_resolves_to_v3_physics_fine_output() {
        let s = settings();
        let e = EffectiveConfig::from_settings(&s);
        assert_eq!(e.engine_mode, EngineMode::Physics);
        assert_eq!(e.motion_mode, MotionMode::Physics);
        assert_eq!(e.quantum, 1);
        assert!(e.v3_active());
        assert!(e.output.physics_like);
        assert!(!e.output.whole_notch);
        assert!(!e.output.skip_legacy_accel);
        assert!(!e.instant);
        assert_eq!(e.easing_mode, EasingMode::QuinticOut);
    }

    #[test]
    fn legacy_pulse_precision_and_whole_notch_resolve_once() {
        // Legacy easing (default non-physics): V3 off, quantum by precision.
        let mut s = settings();
        s.motion_options = MotionOptions {
            precision: Precision::Legacy,
            ..MotionOptions::default()
        };
        let e = EffectiveConfig::from_settings(&s);
        assert_eq!(e.engine_mode, EngineMode::Legacy);
        assert!(!e.v3_active());
        assert_eq!(e.quantum, 12);
        assert!(!e.output.whole_notch);

        // Pulse easing with animation easing on: V3 Pulse.
        s.motion_options = MotionOptions {
            precision: Precision::Unit,
            ..MotionOptions::default()
        };
        s.easing_mode = EasingMode::Pulse;
        let e = EffectiveConfig::from_settings(&s);
        assert_eq!(e.engine_mode, EngineMode::Pulse);
        assert!(e.v3_active());
        assert_eq!(e.quantum, 1);

        // Pulse with animation easing disabled resolves to Legacy/QuinticOut.
        s.animation_easing = false;
        let e = EffectiveConfig::from_settings(&s);
        assert_eq!(e.engine_mode, EngineMode::Legacy);
        assert_eq!(e.easing_mode, EasingMode::QuinticOut);
        assert!(!e.v3_active());

        // PreserveWholeNotches is always the whole-notch compatibility path:
        // V3 off, 120-unit output, no acceleration, QuinticOut.
        s.animation_easing = true;
        s.motion_options = MotionOptions {
            precision: Precision::Unit,
            physics: true,
            ..MotionOptions::default()
        };
        s.wheel_output_mode = WheelOutputMode::PreserveWholeNotches;
        let e = EffectiveConfig::from_settings(&s);
        assert_eq!(e.engine_mode, EngineMode::WholeNotch);
        assert_eq!(e.motion_mode, MotionMode::Legacy);
        assert!(!e.v3_active());
        assert_eq!(e.quantum, 120);
        assert!(e.output.whole_notch);
        assert!(e.output.skip_legacy_accel);
        assert!(!e.output.physics_like);
        assert!(!e.output.flick_momentum);
        assert_eq!(e.easing_mode, EasingMode::QuinticOut);
    }

    #[test]
    fn v3_fallback_to_legacy_normalises_even_with_physics_selected() {
        // Safety mode, legacy timing and instant output all force the legacy
        // engine: QuinticOut, no physics-like acceleration/flick, 12-unit
        // output when not whole-notch.
        for case in 0..4 {
            let mut s = settings();
            s.motion_options = MotionOptions {
                precision: Precision::Unit,
                physics: true,
                adaptive: case == 3,
                detent_cadence: true,
                flick_momentum: true,
                ..MotionOptions::default()
            };
            s.easing_mode = EasingMode::Pulse;
            match case {
                0 => s.suspend_v3_motion = true,
                1 => s.engine_timing = EngineTiming::Legacy,
                2 => s.animation_time_enabled = false,
                _ => {}
            }
            let instant = case == 2 || case == 3;
            let mut e = EffectiveConfig::base_from_settings(&s);
            e.resolve(&s, instant);
            assert_eq!(e.engine_mode, EngineMode::Legacy, "case {case}");
            assert_eq!(e.motion_mode, MotionMode::Legacy, "case {case}");
            assert_eq!(e.quantum, 12, "case {case}");
            assert_eq!(e.easing_mode, EasingMode::QuinticOut, "case {case}");
            assert!(e.animation_easing, "case {case}");
            assert!(!e.output.physics_like, "case {case}");
            assert!(!e.output.flick_momentum, "case {case}");
            assert!(!e.v3_active(), "case {case}");
            assert_eq!(e.instant, instant, "case {case}");
        }
    }

    #[test]
    fn detent_cadence_keeps_legacy_mode_but_physics_like_acceleration() {
        let mut s = settings();
        s.motion_options = MotionOptions {
            precision: Precision::Legacy,
            detent_cadence: true,
            ..MotionOptions::default()
        };
        let e = EffectiveConfig::from_settings(&s);
        assert_eq!(e.engine_mode, EngineMode::Legacy);
        assert!(!e.v3_active());
        assert_eq!(e.quantum, 12);
        assert!(e.output.physics_like);
        assert!(!e.output.flick_momentum);
        assert_eq!(e.easing_mode, EasingMode::QuinticOut);

        // High-res + Pulse + cadence: V3 Pulse still uses the cadence
        // estimator; flick only arms for Physics/Adaptive.
        s.easing_mode = EasingMode::Pulse;
        s.motion_options.precision = Precision::Unit;
        s.motion_options.flick_momentum = true;
        let e = EffectiveConfig::from_settings(&s);
        assert_eq!(e.engine_mode, EngineMode::Pulse);
        assert!(e.v3_active());
        assert!(e.output.physics_like);
        assert!(!e.output.flick_momentum);
    }

    #[test]
    fn profile_overlay_covers_zoom_and_vertical_conversion_fields() {
        let mut s = settings();
        s.smooth_zoom = false;
        s.zoom_invert = false;
        s.zoom_sensitivity = 1.0;
        let mut profile = ScrollProfile::default();
        profile.id = "p".into();
        profile.name = "P".into();
        profile.smooth_zoom = true;
        profile.zoom_invert = true;
        profile.zoom_sensitivity = 2.5;
        profile.vertical_to_horizontal = true;
        let mut e = EffectiveConfig::base_from_settings(&s);
        e.overlay_profile(&profile);
        e.resolve(&s, false);
        assert!(e.smooth_zoom);
        assert!(e.zoom_invert);
        assert_eq!(e.zoom_sensitivity, 2.5);
        assert!(e.vertical_to_horizontal);
    }

    #[test]
    fn motion_extra_fields_are_not_copied_and_do_not_affect_resolution() {
        // F5: `EffectiveConfig` copies only the primitive `MotionOptions`
        // flags consumed by `resolve`; forward-compatible nested `extra`
        // fields stay on `AppSettings`/`ScrollProfile` and must not be
        // deep-cloned into the per-event config or change resolution.
        let mut base = settings();
        let mut with_extra = settings();
        with_extra.motion_options.extra.insert(
            "future_knob".into(),
            serde_json::json!({"nested": [1, 2, 3], "s": "x".repeat(64)}),
        );
        let e_base = EffectiveConfig::from_settings(&base);
        let e_extra = EffectiveConfig::from_settings(&with_extra);
        assert_eq!(
            e_base, e_extra,
            "unknown motion_options.extra must not change the resolved config"
        );

        // Every known flag still reaches `resolve` through the overlay:
        // Twelve precision, physics, cadence and flick (physics_like + flick).
        let mut profile = ScrollProfile::default();
        profile.id = "p".into();
        profile.name = "P".into();
        profile.motion_options = MotionOptions {
            precision: Precision::Twelve,
            physics: true,
            adaptive: false,
            detent_cadence: true,
            flick_momentum: true,
            cancel_on_reversal: true,
            extra: Default::default(),
        };
        let mut profile_extra = profile.clone();
        profile_extra
            .motion_options
            .extra
            .insert("future_knob".into(), serde_json::json!({"n": {"x": 1}}));
        let resolve_with = |p: &ScrollProfile, s: &AppSettings| {
            let mut e = EffectiveConfig::base_from_settings(s);
            e.overlay_profile(p);
            e.resolve(s, false);
            e
        };
        let a = resolve_with(&profile, &base);
        let b = resolve_with(&profile_extra, &with_extra);
        assert_eq!(a, b, "profile extra must not change the resolved config");
        assert_eq!(a.engine_mode, EngineMode::Physics);
        assert_eq!(a.quantum, 12);
        assert!(a.output.physics_like);
        assert!(a.output.flick_momentum);
        assert!(!a.output.precision_legacy);

        // Adaptive + flick still resolves as before through the reduced flags.
        let mut adaptive = ScrollProfile::default();
        adaptive.id = "a".into();
        adaptive.name = "A".into();
        adaptive.motion_options = MotionOptions {
            precision: Precision::Unit,
            adaptive: true,
            flick_momentum: true,
            ..MotionOptions::default()
        };
        let mut e = EffectiveConfig::base_from_settings(&base);
        e.overlay_profile(&adaptive);
        e.resolve(&base, false);
        assert_eq!(e.engine_mode, EngineMode::Adaptive);
        assert_eq!(e.quantum, 1);
        assert!(e.output.physics_like);
        assert!(e.output.flick_momentum);
        // cancel_on_reversal was never read by resolve/engine; it stays a
        // settings-only compatibility field.
        let mut tw = with_extra.clone();
        tw.motion_options.cancel_on_reversal = !tw.motion_options.cancel_on_reversal;
        assert_eq!(
            EffectiveConfig::from_settings(&tw),
            EffectiveConfig::from_settings(&with_extra)
        );
        let _ = &mut base;
    }
}
