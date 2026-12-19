//! Scroll presets from the app's `Ai` table plus onboarding defaults.

use crate::settings::{
    AppSettings, EasingMode, ModifierPassthrough, ShiftWheelBehavior, WheelOutputMode,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PresetId {
    Slow,
    Default,
    Fast,
    Snappy,
    MacLike,
    Linear,
    Office,
    Design,
    Reading,
}

impl PresetId {
    pub const ALL: &'static [PresetId] = &[
        PresetId::Slow,
        PresetId::Default,
        PresetId::Fast,
        PresetId::Snappy,
        PresetId::MacLike,
        PresetId::Linear,
    ];

    /// Six main presets plus the three context suggestions exposed in the
    /// profile editor / onboarding.
    pub const ALL_WITH_SUGGESTIONS: &'static [PresetId] = &[
        PresetId::Slow,
        PresetId::Default,
        PresetId::Fast,
        PresetId::Snappy,
        PresetId::MacLike,
        PresetId::Linear,
        PresetId::Office,
        PresetId::Design,
        PresetId::Reading,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            PresetId::Slow => "slow",
            PresetId::Default => "default",
            PresetId::Fast => "fast",
            PresetId::Snappy => "snappy",
            PresetId::MacLike => "mac_like",
            PresetId::Linear => "linear",
            PresetId::Office => "office",
            PresetId::Design => "design",
            PresetId::Reading => "reading",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        Some(match value {
            "slow" => PresetId::Slow,
            "default" => PresetId::Default,
            "fast" => PresetId::Fast,
            "snappy" => PresetId::Snappy,
            "mac_like" => PresetId::MacLike,
            "linear" => PresetId::Linear,
            "office" => PresetId::Office,
            "design" => PresetId::Design,
            "reading" => PresetId::Reading,
            _ => return None,
        })
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PresetParams {
    pub step_size_px: f64,
    pub animation_time_ms: f64,
    pub max_velocity: f64,
    pub acceleration_max: f64,
}

pub fn params(id: PresetId) -> PresetParams {
    let (step, time, vel, accel) = match id {
        PresetId::Slow => (80.0, 600.0, 10.0, 4.0),
        PresetId::Default => (144.0, 220.0, 20.0, 10.0),
        PresetId::Fast => (160.0, 280.0, 30.0, 10.0),
        PresetId::Snappy => (200.0, 200.0, 40.0, 14.0),
        PresetId::MacLike => (100.0, 500.0, 15.0, 6.0),
        PresetId::Linear => (120.0, 360.0, 5.0, 1.0),
        PresetId::Office => (120.0, 250.0, 15.0, 4.0),
        PresetId::Design => (60.0, 150.0, 5.0, 1.0),
        PresetId::Reading => (90.0, 450.0, 12.0, 3.0),
    };
    PresetParams {
        step_size_px: step,
        animation_time_ms: time,
        max_velocity: vel,
        acceleration_max: accel,
    }
}

/// Detect which preset the four global feel sliders currently match.
pub fn detect(current: PresetParams) -> Option<PresetId> {
    PresetId::ALL_WITH_SUGGESTIONS.iter().copied().find(|id| {
        let p = params(*id);
        (p.step_size_px - current.step_size_px).abs() < 1e-9
            && (p.animation_time_ms - current.animation_time_ms).abs() < 1e-9
            && (p.max_velocity - current.max_velocity).abs() < 1e-9
            && (p.acceleration_max - current.acceleration_max).abs() < 1e-9
    })
}

/// Apply a preset to the global settings. Only the four preset sliders are
/// changed, matching the Tauri frontend (`s(Ai[a])`).
pub fn apply_preset(settings: &mut AppSettings, id: PresetId) {
    let p = params(id);
    settings.step_size_px = p.step_size_px;
    settings.animation_time_ms = p.animation_time_ms;
    settings.max_velocity = p.max_velocity;
    settings.acceleration_max = p.acceleration_max;
}

pub fn apply_preset_to_profile(profile: &mut crate::settings::ScrollProfile, id: PresetId) {
    let p = params(id);
    profile.step_size_px = p.step_size_px;
    profile.animation_time_ms = p.animation_time_ms;
    profile.max_velocity = p.max_velocity;
    profile.acceleration_max = p.acceleration_max;
}

pub fn detect_profile(profile: &crate::settings::ScrollProfile) -> Option<PresetId> {
    detect(PresetParams {
        step_size_px: profile.step_size_px,
        animation_time_ms: profile.animation_time_ms,
        max_velocity: profile.max_velocity,
        acceleration_max: profile.acceleration_max,
    })
}

/// Onboarding categories and their suggested preset.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UseCase {
    Reader,
    Coder,
    Designer,
    General,
}

impl UseCase {
    pub fn suggested_preset(self) -> PresetId {
        match self {
            UseCase::Reader => PresetId::Reading,
            UseCase::Coder => PresetId::Snappy,
            UseCase::Designer => PresetId::Design,
            UseCase::General => PresetId::Default,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OnboardingFeel {
    Glide,
    Balanced,
    Snappy,
}

impl OnboardingFeel {
    pub fn preset(self) -> PresetId {
        match self {
            OnboardingFeel::Glide => PresetId::MacLike,
            OnboardingFeel::Balanced => PresetId::Default,
            OnboardingFeel::Snappy => PresetId::Snappy,
        }
    }
}

/// Apply the onboarding choices, mirroring the Tauri wizard:
/// - feel picks a preset
/// - base settings are pinned to predictable values (`shift_wheel_behavior`
///   Preserve, smooth pulses, ExponentialOut with easing on)
/// - Coder/Designer pass Ctrl and Alt wheel shortcuts straight through.
pub fn apply_onboarding(settings: &mut AppSettings, use_case: UseCase, feel: OnboardingFeel) {
    let preset = match feel {
        OnboardingFeel::Glide => PresetId::MacLike,
        OnboardingFeel::Balanced => PresetId::Default,
        OnboardingFeel::Snappy => PresetId::Snappy,
    };
    apply_preset(settings, preset);
    settings.shift_wheel_behavior = ShiftWheelBehavior::Preserve;
    settings.wheel_output_mode = WheelOutputMode::SmoothPulses;
    settings.easing_mode = EasingMode::ExponentialOut;
    settings.animation_easing = true;
    settings.motion_options = Default::default();
    if matches!(use_case, UseCase::Coder | UseCase::Designer) {
        settings.modifier_passthrough = ModifierPassthrough {
            ctrl: true,
            alt: true,
            clear_inertia_on_press: true,
        };
    }
}

/// "Just smooth it" onboarding path: a balanced preset with defaults.
pub fn apply_quick_onboarding(settings: &mut AppSettings) {
    apply_preset(settings, PresetId::Default);
    settings.shift_wheel_behavior = ShiftWheelBehavior::Preserve;
    settings.wheel_output_mode = WheelOutputMode::SmoothPulses;
    settings.easing_mode = EasingMode::ExponentialOut;
    settings.animation_easing = true;
    settings.motion_options = Default::default();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preset_table_matches_tauri_values() {
        let d = params(PresetId::Default);
        assert_eq!(
            (d.step_size_px, d.animation_time_ms, d.max_velocity, d.acceleration_max),
            (144.0, 220.0, 20.0, 10.0)
        );
        let s = params(PresetId::Snappy);
        assert_eq!(
            (s.step_size_px, s.animation_time_ms, s.max_velocity, s.acceleration_max),
            (200.0, 200.0, 40.0, 14.0)
        );
        let l = params(PresetId::Linear);
        assert_eq!((l.max_velocity, l.acceleration_max), (5.0, 1.0));
        assert_eq!(params(PresetId::MacLike).animation_time_ms, 500.0);
    }

    #[test]
    fn detect_roundtrip() {
        for id in PresetId::ALL_WITH_SUGGESTIONS {
            let mut settings = AppSettings::default();
            apply_preset(&mut settings, *id);
            assert_eq!(detect(params(*id)), Some(*id));
        }
        let mut settings = AppSettings::default();
        apply_preset(&mut settings, PresetId::Default);
        assert_eq!(
            detect(PresetParams {
                step_size_px: settings.step_size_px,
                animation_time_ms: settings.animation_time_ms,
                max_velocity: settings.max_velocity,
                acceleration_max: settings.acceleration_max,
            }),
            Some(PresetId::Default)
        );
    }

    #[test]
    fn onboarding_apply() {
        let mut settings = AppSettings::default();
        apply_onboarding(&mut settings, UseCase::Coder, OnboardingFeel::Snappy);
        assert_eq!(settings.animation_time_ms, 200.0);
        assert_eq!(settings.acceleration_max, 14.0);
        assert!(settings.modifier_passthrough.ctrl);
        assert!(settings.modifier_passthrough.alt);
        assert_eq!(settings.easing_mode, EasingMode::ExponentialOut);
        assert_eq!(settings.motion_options, Default::default());

        let mut settings = AppSettings::default();
        apply_onboarding(&mut settings, UseCase::Reader, OnboardingFeel::Glide);
        assert_eq!(settings.animation_time_ms, 500.0);
        assert!(!settings.modifier_passthrough.ctrl);
    }
}
