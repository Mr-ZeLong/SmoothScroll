//! On-disk settings schema (schema version 3), compatible with the Tauri
//! v1.41 `settings.json` in `%APPDATA%\SmoothScroll\SmoothScroll\config`.
//!
//! The structs intentionally keep unknown JSON fields (via `extra`) so a
//! config written by a newer/older build is not silently destroyed.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::BTreeMap;
use std::fmt;

pub const CURRENT_SCHEMA_VERSION: u32 = 3;
/// Version of the built-in scroll defaults. Configs written before the presets
/// were removed (version 0), the first Legacy-based default (version 1), and
/// the first Physics-only default (version 2) are migrated once; version 3
/// (the short-lived WeChat pass-through default) is reverted to Physics in
/// version 4; see [`AppSettings::migrate_default_style`].
pub const CURRENT_STYLE_VERSION: u32 = 4;
pub const DEFAULT_PROFILE_ID: &str = "default";
/// Value stored in `app_profiles` to disable smoothing for an app.
pub const PROFILE_DISABLED: &str = "__disabled__";
/// Sentinel used by the UI for "all monitors" when assigning an app profile.
pub const ALL_MONITORS: &str = "__all__";

// The single built-in default feel: the Physics engine at 1 px output
// precision. A new wheel notch retargets the existing physics state instead of
// starting a fresh ease-out segment, so velocity ramps and decays continuously
// across notches; at 160 Hz a 144 px notch is spread over ~35 frames with a
// 7 px maximum step (vs 23 px / 20 frames for the old Legacy 190 ms default).
// See `docs/research/xiaomi-feel.md`.
pub const DEFAULT_STYLE_STEP_PX: f64 = 144.0;
pub const DEFAULT_STYLE_ANIMATION_MS: f64 = 260.0;
pub const DEFAULT_STYLE_MAX_VELOCITY: f64 = 20.0;
pub const DEFAULT_STYLE_ACCELERATION_MAX: f64 = 4.0;
pub const DEFAULT_STYLE_TAIL_RATIO: f64 = 5.0;
pub const DEFAULT_STYLE_PHYSICS: bool = true;

/// Outcome of the one-time preset-to-single-default style migration.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StyleMigration {
    /// The config was upgraded and should be written back to disk.
    pub changed: bool,
    /// Removed preset whose four feel sliders matched, if any.
    pub replaced_preset: Option<&'static str>,
    /// The config still matched the first (Legacy 144/190/20/8) built-in
    /// default and was upgraded to the current Physics-based default.
    pub upgraded_previous_default: bool,
    /// The short-lived default WeChat pass-through binding (v3) was removed.
    pub removed_passthrough_apps: bool,
}

/// Feel sliders of style version 1 (the first preset-free default).
const V1_DEFAULT_STYLE: [f64; 4] = [144.0, 190.0, 20.0, 8.0];

/// Feel sliders of style version 3 (the Physics default that briefly shipped
/// with the built-in WeChat pass-through binding). Historical values: the
/// current default may move on, so keep the literals fixed.
const V3_DEFAULT_STYLE: [f64; 4] = [144.0, 260.0, 20.0, 4.0];

/// The four feel sliders of every preset that existed before the presets were
/// removed from the app. Only used to recognise old configs in the one-time
/// migration to the single default style.
const REMOVED_PRESETS: &[(&str, [f64; 4])] = &[
    ("slow", [80.0, 600.0, 10.0, 4.0]),
    ("default", [144.0, 220.0, 20.0, 10.0]),
    ("fast", [160.0, 280.0, 30.0, 10.0]),
    ("snappy", [200.0, 200.0, 40.0, 14.0]),
    ("mac_like", [100.0, 500.0, 15.0, 6.0]),
    ("linear", [120.0, 360.0, 5.0, 1.0]),
    ("office", [120.0, 250.0, 15.0, 4.0]),
    ("design", [60.0, 150.0, 5.0, 1.0]),
    ("reading", [90.0, 450.0, 12.0, 3.0]),
];

/// Missing `style_default_version` fields (configs written before presets were
/// removed) must deserialize as 0 so the migration runs exactly once.
fn legacy_style_version() -> u32 {
    0
}

macro_rules! string_enum {
    (
        $(#[$meta:meta])*
        pub enum $name:ident {
            $( $(#[$vmeta:meta])* $variant:ident => $lit:literal ),+ $(,)?
        }
        default $default:ident
    ) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
        pub enum $name {
            $( $(#[$vmeta])* $variant ),+
        }

        impl $name {
            pub const ALL: &'static [$name] = &[$($name::$variant),+];

            pub const fn as_str(self) -> &'static str {
                match self {
                    $($name::$variant => $lit),+
                }
            }

            pub fn parse(value: &str) -> Option<Self> {
                match value {
                    $($lit => Some($name::$variant),)+
                    _ => None,
                }
            }
        }

        impl Default for $name {
            fn default() -> Self {
                $name::$default
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_str(self.as_str())
            }
        }

        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
                let raw = String::deserialize(deserializer)?;
                // Unknown values fall back to the default instead of making the
                // entire settings file unreadable (e.g. after a downgrade).
                Ok(Self::parse(&raw).unwrap_or_default())
            }
        }
    };
}

string_enum! {
    /// Base easing shape. `Pulse` selects the legacy V3 pulse engine; Physics
    /// and Adaptive are selected through `MotionOptions` (the UI derives the
    /// active V3 mode the same way the Tauri app did).
    pub enum EasingMode {
        ExponentialOut => "ExponentialOut",
        CubicOut => "CubicOut",
        QuinticOut => "QuinticOut",
        Linear => "Linear",
        Pulse => "Pulse",
    }
    default QuinticOut
}

string_enum! {
    /// Output precision of the V3 motion path.
    pub enum Precision {
        /// Keep the old route (V3 disabled for legacy motion).
        Legacy => "legacy",
        /// Emit fine 1-wheel-unit increments.
        Unit => "unit",
        /// Explicitly opt into V3 with 12-unit increments.
        Twelve => "twelve",
    }
    default Legacy
}

string_enum! {
    pub enum ShiftWheelBehavior {
        Preserve => "Preserve",
        ConvertToHorizontal => "ConvertToHorizontal",
    }
    default Preserve
}

string_enum! {
    pub enum WheelOutputMode {
        SmoothPulses => "SmoothPulses",
        PreserveWholeNotches => "PreserveWholeNotches",
        Raw => "Raw",
    }
    default SmoothPulses
}

string_enum! {
    pub enum EngineTiming {
        Windows => "windows",
        Legacy => "legacy",
    }
    default Windows
}

string_enum! {
    pub enum RespectReduceMotion {
        Auto => "Auto",
        Always => "Always",
        Never => "Never",
    }
    default Auto
}

string_enum! {
    pub enum Theme {
        Light => "Light",
        Dark => "Dark",
        System => "System",
    }
    default System
}

string_enum! {
    pub enum QuickScrollModifier {
        None => "none",
        Ctrl => "ctrl",
        Alt => "alt",
        Shift => "shift",
        CtrlAlt => "ctrl_alt",
    }
    default None
}

/// Active motion engine derived from settings, matching the Tauri frontend's
/// `Qn(settings)` helper.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MotionMode {
    Legacy,
    Pulse,
    Physics,
    Adaptive,
}

impl MotionMode {
    pub fn as_str(self) -> &'static str {
        match self {
            MotionMode::Legacy => "legacy",
            MotionMode::Pulse => "pulse",
            MotionMode::Physics => "physics",
            MotionMode::Adaptive => "adaptive",
        }
    }
}

/// Extra Engine V3 knobs (`motion_options` in settings JSON).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MotionOptions {
    #[serde(default)]
    pub precision: Precision,
    #[serde(default)]
    pub cancel_on_reversal: bool,
    #[serde(default)]
    pub detent_cadence: bool,
    #[serde(default)]
    pub physics: bool,
    #[serde(default)]
    pub adaptive: bool,
    #[serde(default)]
    pub flick_momentum: bool,
}

impl Default for MotionOptions {
    fn default() -> Self {
        Self {
            precision: Precision::Legacy,
            cancel_on_reversal: false,
            detent_cadence: false,
            physics: false,
            adaptive: false,
            flick_momentum: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ModifierPassthrough {
    pub ctrl: bool,
    pub alt: bool,
    pub clear_inertia_on_press: bool,
}

impl Default for ModifierPassthrough {
    fn default() -> Self {
        Self {
            ctrl: false,
            alt: false,
            clear_inertia_on_press: true,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceProfile {
    pub device_key: String,
    #[serde(default)]
    pub name: String,
    pub enabled: Option<bool>,
    pub step_size_px: Option<f64>,
    pub speed_multiplier: Option<f64>,
    pub animation_time_ms: Option<f64>,
    pub reverse_wheel_direction: Option<bool>,
    pub horizontal_smoothness: Option<bool>,
    /// Device-profile compatibility field only: the real v1.41 WASM has no
    /// high-res threshold parser/state and ignores it; kept so existing configs
    /// round-trip unchanged.
    pub high_res_threshold: Option<f64>,
    pub high_res_soft_knee_boost: Option<f64>,
    pub high_res_grab_grace_ms: Option<f64>,
}

/// Named scroll profile. The Tauri core's `ScrollProfile` serializes 22 fields;
/// this mirrors them exactly and tolerates missing fields for forward/backward
/// compatibility.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ScrollProfile {
    pub id: String,
    pub name: String,
    pub step_size_px: f64,
    pub animation_time_ms: f64,
    pub max_velocity: f64,
    pub acceleration_max: f64,
    pub tail_to_head_ratio: f64,
    pub animation_easing: bool,
    pub easing_mode: EasingMode,
    pub motion_options: MotionOptions,
    pub reverse_wheel_direction: bool,
    pub horizontal_smoothness: bool,
    pub shift_wheel_behavior: ShiftWheelBehavior,
    pub wheel_output_mode: WheelOutputMode,
    pub smooth_zoom: bool,
    pub zoom_invert: bool,
    pub zoom_sensitivity: f64,
    pub vertical_to_horizontal: bool,
    pub coast_brake_on_reversal: bool,
    pub max_speed_px_s: Option<f64>,
    pub high_res_soft_knee_boost: f64,
    pub high_res_grab_grace_ms: f64,
}

impl Default for ScrollProfile {
    fn default() -> Self {
        Self {
            id: String::new(),
            name: String::new(),
            step_size_px: 144.0,
            animation_time_ms: 220.0,
            max_velocity: 20.0,
            acceleration_max: 10.0,
            tail_to_head_ratio: 5.0,
            animation_easing: true,
            easing_mode: EasingMode::QuinticOut,
            motion_options: MotionOptions::default(),
            reverse_wheel_direction: false,
            horizontal_smoothness: false,
            shift_wheel_behavior: ShiftWheelBehavior::Preserve,
            wheel_output_mode: WheelOutputMode::SmoothPulses,
            smooth_zoom: false,
            zoom_invert: false,
            zoom_sensitivity: 1.0,
            vertical_to_horizontal: false,
            coast_brake_on_reversal: false,
            max_speed_px_s: None,
            high_res_soft_knee_boost: 0.0,
            high_res_grab_grace_ms: 0.0,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MonitorProfile {
    pub device_name: String,
    pub friendly_name: String,
    pub profile_id: String,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppMonitorProfile {
    pub process_name: String,
    pub device_name: String,
    pub friendly_name: String,
    pub profile_id: String,
}

pub fn default_known_games() -> Vec<String> {
    [
        "LeagueOfLegends.exe",
        "VALORANT.exe",
        "csgo.exe",
        "cs2.exe",
        "dota2.exe",
        "ApexLegends.exe",
        "RainbowSix.exe",
        "FortniteClient-Win64-Shipping.exe",
        "PUBG.exe",
        "GTA5.exe",
        "RDR2.exe",
        "eldenring.exe",
        "Cyberpunk2077.exe",
        "witcher3.exe",
        "MinecraftLauncher.exe",
        "javaw.exe",
        "RocketLeague.exe",
        "Overwatch.exe",
        "Overwatch2.exe",
        "WoW.exe",
        "ffxiv_dx11.exe",
        "warframe.exe",
        "factorio.exe",
        "Terraria.exe",
        "StardewValley.exe",
        "ETS2.exe",
        "ats.exe",
        "dishonored2.exe",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}

/// Complete persisted settings. Field names and enum spellings match the
/// existing SmoothScroll `settings.json` (schema 3).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppSettings {
    pub settings_schema_version: u32,
    /// Version of the built-in default feel; 0/missing means a pre-preset-removal
    /// config that should be checked by `migrate_default_style`.
    #[serde(default = "legacy_style_version")]
    pub style_default_version: u32,
    pub enabled: bool,
    pub step_size_px: f64,
    pub animation_time_ms: f64,
    pub animation_time_enabled: bool,
    pub acceleration_max: f64,
    pub max_velocity: f64,
    pub tail_to_head_ratio: f64,
    pub animation_easing: bool,
    pub easing_mode: EasingMode,
    pub horizontal_smoothness: bool,
    pub shift_wheel_behavior: ShiftWheelBehavior,
    pub wheel_output_mode: WheelOutputMode,
    pub motion_options: MotionOptions,
    pub horizontal_invert: bool,
    pub reverse_wheel_direction: bool,
    pub direction_sync_enabled: bool,
    pub start_with_os: bool,
    pub start_minimized: bool,
    pub language: String,
    pub theme: Theme,
    pub enable_global_hotkey: bool,
    pub hotkey_accelerator: String,
    pub show_tray_icon_state: bool,
    pub excluded_apps: Vec<String>,
    pub engine_timing: EngineTiming,
    pub compositor_pacing: bool,
    pub suspend_v3_motion: bool,
    pub discrete_wheel_apps: Vec<String>,
    pub profiles: Vec<ScrollProfile>,
    pub app_profiles: BTreeMap<String, String>,
    pub game_mode_enabled: bool,
    pub game_mode_known_apps: Vec<String>,
    pub edge_scroll_enabled: bool,
    pub edge_scroll_zone_px: f64,
    pub edge_scroll_max_notches_per_sec: f64,
    pub edge_scroll_modifier_required: bool,
    pub edge_scroll_modifier: String,
    pub touchpad_smoothing_enabled: bool,
    pub touchpad_pixel_multiplier: f64,
    pub touchpad_acceleration_factor: f64,
    pub respect_reduce_motion: RespectReduceMotion,
    pub modifier_passthrough: ModifierPassthrough,
    pub smooth_zoom: bool,
    pub zoom_invert: bool,
    pub zoom_sensitivity: f64,
    pub onboarding_completed_at: Option<i64>,
    pub auto_disable_windows_apps: bool,
    pub monitor_profiles: Vec<MonitorProfile>,
    pub app_monitor_profiles: Vec<AppMonitorProfile>,
    pub force_enable_all_apps: bool,
    pub active_profile: String,
    pub coast_brake_on_reversal: bool,
    pub max_speed_px_s: Option<f64>,
    pub high_res_soft_knee_boost: f64,
    pub high_res_grab_grace_ms: f64,
    pub screen_span_scale: bool,
    pub precise_scroll_multiplier: f64,
    pub quick_scroll_multiplier: f64,
    pub quick_scroll_modifier: QuickScrollModifier,
    pub device_profiles: Vec<DeviceProfile>,
    pub vertical_to_horizontal_apps: Vec<String>,
    pub dismissed_announcement_id: Option<String>,
    /// Preserve unknown fields from future/older schemas.
    #[serde(flatten)]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            settings_schema_version: CURRENT_SCHEMA_VERSION,
            style_default_version: CURRENT_STYLE_VERSION,
            enabled: true,
            step_size_px: DEFAULT_STYLE_STEP_PX,
            animation_time_ms: DEFAULT_STYLE_ANIMATION_MS,
            animation_time_enabled: true,
            acceleration_max: DEFAULT_STYLE_ACCELERATION_MAX,
            max_velocity: DEFAULT_STYLE_MAX_VELOCITY,
            tail_to_head_ratio: DEFAULT_STYLE_TAIL_RATIO,
            animation_easing: true,
            easing_mode: EasingMode::QuinticOut,
            horizontal_smoothness: true,
            shift_wheel_behavior: ShiftWheelBehavior::Preserve,
            wheel_output_mode: WheelOutputMode::SmoothPulses,
            motion_options: MotionOptions {
                precision: Precision::Unit,
                physics: DEFAULT_STYLE_PHYSICS,
                ..MotionOptions::default()
            },
            horizontal_invert: false,
            reverse_wheel_direction: false,
            direction_sync_enabled: false,
            start_with_os: false,
            start_minimized: true,
            language: "en".to_owned(),
            theme: Theme::System,
            enable_global_hotkey: true,
            hotkey_accelerator: "Ctrl+Alt+S".to_owned(),
            show_tray_icon_state: true,
            excluded_apps: Vec::new(),
            engine_timing: EngineTiming::Windows,
            compositor_pacing: true,
            suspend_v3_motion: false,
            discrete_wheel_apps: Vec::new(),
            profiles: Vec::new(),
            app_profiles: BTreeMap::new(),
            game_mode_enabled: true,
            game_mode_known_apps: default_known_games(),
            edge_scroll_enabled: false,
            edge_scroll_zone_px: 40.0,
            edge_scroll_max_notches_per_sec: 5.0,
            edge_scroll_modifier_required: false,
            edge_scroll_modifier: "Alt".to_owned(),
            touchpad_smoothing_enabled: false,
            touchpad_pixel_multiplier: 1.0,
            touchpad_acceleration_factor: 1.0,
            respect_reduce_motion: RespectReduceMotion::Auto,
            modifier_passthrough: ModifierPassthrough::default(),
            smooth_zoom: false,
            zoom_invert: false,
            zoom_sensitivity: 1.0,
            onboarding_completed_at: None,
            auto_disable_windows_apps: true,
            monitor_profiles: Vec::new(),
            app_monitor_profiles: Vec::new(),
            force_enable_all_apps: false,
            active_profile: DEFAULT_PROFILE_ID.to_owned(),
            coast_brake_on_reversal: false,
            max_speed_px_s: None,
            high_res_soft_knee_boost: 0.0,
            high_res_grab_grace_ms: 0.0,
            screen_span_scale: false,
            precise_scroll_multiplier: 0.35,
            quick_scroll_multiplier: 2.5,
            quick_scroll_modifier: QuickScrollModifier::None,
            device_profiles: Vec::new(),
            vertical_to_horizontal_apps: Vec::new(),
            dismissed_announcement_id: None,
            extra: BTreeMap::new(),
        }
    }
}

impl AppSettings {
    /// v3 added a default `weixin -> Disabled (pass-through)` binding. Native
    /// WeChat scrolling did not fix the 公众号 stutter and made other WeChat
    /// pages feel worse than Physics, so v4 removes that default binding again.
    /// Callers only invoke this for the stock v3 default feel; a custom v3
    /// style and a custom WeChat binding (a real profile) are left untouched.
    fn remove_default_wechat_passthrough(&mut self) -> bool {
        let keys: Vec<String> = self
            .app_profiles
            .iter()
            .filter(|(key, value)| {
                canonical_process_key(key) == "weixin" && value.as_str() == PROFILE_DISABLED
            })
            .map(|(key, _)| key.clone())
            .collect();
        for key in &keys {
            self.app_profiles.remove(key);
        }
        !keys.is_empty()
    }

    /// Reset every feel-related field to the single built-in default style.
    ///
    /// Used by the one-time preset migration and by the setup wizard. It does
    /// not touch app-specific preferences such as Shift+wheel behaviour,
    /// direction, hotkeys, exclusions, profiles or startup options. Safety mode
    /// and legacy timing are cleared because they would otherwise override the
    /// default feel.
    pub fn apply_default_style(&mut self) {
        self.step_size_px = DEFAULT_STYLE_STEP_PX;
        self.animation_time_ms = DEFAULT_STYLE_ANIMATION_MS;
        self.animation_time_enabled = true;
        self.animation_easing = true;
        self.acceleration_max = DEFAULT_STYLE_ACCELERATION_MAX;
        self.max_velocity = DEFAULT_STYLE_MAX_VELOCITY;
        self.tail_to_head_ratio = DEFAULT_STYLE_TAIL_RATIO;
        self.easing_mode = EasingMode::QuinticOut;
        self.motion_options = MotionOptions {
            precision: Precision::Unit,
            physics: DEFAULT_STYLE_PHYSICS,
            ..MotionOptions::default()
        };
        self.horizontal_smoothness = true;
        self.compositor_pacing = true;
        self.wheel_output_mode = WheelOutputMode::SmoothPulses;
        self.engine_timing = EngineTiming::Windows;
        self.suspend_v3_motion = false;
        self.style_default_version = CURRENT_STYLE_VERSION;
    }

    fn matches_removed_preset(&self) -> Option<&'static str> {
        let current = [
            self.step_size_px,
            self.animation_time_ms,
            self.max_velocity,
            self.acceleration_max,
        ];
        REMOVED_PRESETS
            .iter()
            .find(|(_, params)| {
                params
                    .iter()
                    .zip(current.iter())
                    .all(|(a, b)| (a - b).abs() < 1e-9)
            })
            .map(|(name, _)| *name)
    }

    /// True for the first preset-free default (style version 1): 144/190/20/8
    /// with Fine output and QuinticOut easing. It was superseded because every
    /// new notch restarted the ease-out, producing a stepped, per-notch
    /// velocity pattern.
    ///
    /// The engine flags (Physics/Adaptive/flick/cadence/reversal) are ignored
    /// here: switching the mode in Advanced while keeping the four feel sliders
    /// still means the config is on the old default tuning. This also upgrades
    /// configs where the user already tried Physics manually at T=190/am=8.
    fn matches_v1_default_style(&self) -> bool {
        let current = [
            self.step_size_px,
            self.animation_time_ms,
            self.max_velocity,
            self.acceleration_max,
        ];
        V1_DEFAULT_STYLE
            .iter()
            .zip(current.iter())
            .all(|(a, b)| (a - b).abs() < 1e-9)
            && self.easing_mode == EasingMode::QuinticOut
            && self.animation_easing
            && self.motion_options.precision == Precision::Unit
    }

    /// True for the style-version-3 built-in default: Physics 144/260/20/4,
    /// QuinticOut, Fine output, horizontal smoothing + compositor pacing on,
    /// V3 active on the Windows/SmoothPulses path with safety mode off and
    /// the optional V3-native flags off. Only when the feel is still the
    /// stock v3 default is `weixin -> Disabled` treated as the built-in
    /// binding that v4 reverts; a customised v3 config keeps its WeChat
    /// binding (it may be a deliberate user choice).
    fn matches_v3_default_style(&self) -> bool {
        let current = [
            self.step_size_px,
            self.animation_time_ms,
            self.max_velocity,
            self.acceleration_max,
        ];
        V3_DEFAULT_STYLE
            .iter()
            .zip(current.iter())
            .all(|(a, b)| (a - b).abs() < 1e-9)
            && self.easing_mode == EasingMode::QuinticOut
            && self.animation_easing
            && self.motion_options.precision == Precision::Unit
            && self.motion_options.physics
            && !self.motion_options.adaptive
            && !self.motion_options.flick_momentum
            && !self.motion_options.detent_cadence
            && !self.motion_options.cancel_on_reversal
            && self.horizontal_smoothness
            && self.compositor_pacing
            && self.animation_time_enabled
            && self.engine_timing == EngineTiming::Windows
            && !self.suspend_v3_motion
            && self.wheel_output_mode == WheelOutputMode::SmoothPulses
    }

    /// One-time upgrade from the removed preset styles to the single default
    /// feel, and from the first (Legacy 144/190/20/8) default to the current
    /// Physics-based default. Configs whose four feel sliders exactly match one
    /// of the removed presets, or that still match the version-1 default, are
    /// switched; custom hand-tuned values are left untouched. Version-3
    /// configs that still match the stock v3 default feel lose the default
    /// WeChat pass-through binding (v4 revert); custom v3 configs keep it. The
    /// style version marker is bumped either way.
    pub fn migrate_default_style(&mut self) -> StyleMigration {
        if self.style_default_version >= CURRENT_STYLE_VERSION {
            return StyleMigration::default();
        }
        let previous = self.style_default_version;
        let replaced = if previous == 0 {
            self.matches_removed_preset()
        } else {
            None
        };
        let upgraded_previous_default =
            previous == 1 && replaced.is_none() && self.matches_v1_default_style();
        if replaced.is_some() || upgraded_previous_default {
            self.apply_default_style();
        } else {
            self.style_default_version = CURRENT_STYLE_VERSION;
        }
        // v3's default WeChat pass-through was reverted: native WeChat scroll
        // did not fix the 公众号 list and felt worse than Physics elsewhere.
        // Only drop the binding when the feel is still the stock v3 default;
        // a customised v3 config keeps it so a manual Disabled assignment is
        // not silently lost.
        let removed_passthrough_apps = previous == 3
            && self.matches_v3_default_style()
            && self.remove_default_wechat_passthrough();
        StyleMigration {
            changed: true,
            replaced_preset: replaced,
            upgraded_previous_default,
            removed_passthrough_apps,
        }
    }

    /// Derive the active motion mode exactly like the Tauri frontend did:
    /// Adaptive > Physics > Pulse (easing_mode Pulse with easing enabled) > Legacy.
    pub fn motion_mode(&self) -> MotionMode {
        self.motion_mode_for(
            &self.motion_options,
            self.easing_mode,
            self.animation_easing,
        )
    }

    pub fn motion_mode_for(
        &self,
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

    /// Engine V3 motion is active only on the Windows timing path, with
    /// animation time enabled, smooth pulses output, and safety mode off.
    pub fn v3_native_active(&self) -> bool {
        self.engine_timing == EngineTiming::Windows
            && !self.suspend_v3_motion
            && self.animation_time_enabled
            && self.wheel_output_mode == WheelOutputMode::SmoothPulses
            && self.motion_mode() != MotionMode::Legacy
    }

    /// Clamp numeric fields into supported ranges and normalize process keys.
    pub fn sanitize(&mut self) {
        self.settings_schema_version = CURRENT_SCHEMA_VERSION;
        self.step_size_px = clamp_finite(self.step_size_px, 10.0, 500.0, 144.0);
        self.animation_time_ms = clamp_finite(self.animation_time_ms, 50.0, 1500.0, 220.0);
        self.acceleration_max = clamp_finite(self.acceleration_max, 1.0, 20.0, 10.0);
        self.max_velocity = clamp_finite(self.max_velocity, 5.0, 50.0, 20.0);
        self.tail_to_head_ratio = clamp_finite(self.tail_to_head_ratio, 1.0, 20.0, 5.0);
        self.zoom_sensitivity = clamp_finite(self.zoom_sensitivity, 0.25, 4.0, 1.0);
        self.touchpad_pixel_multiplier =
            clamp_finite(self.touchpad_pixel_multiplier, 0.5, 3.0, 1.0);
        self.touchpad_acceleration_factor =
            clamp_finite(self.touchpad_acceleration_factor, 0.0, 3.0, 1.0);
        self.high_res_soft_knee_boost = clamp_finite(self.high_res_soft_knee_boost, 0.0, 4.0, 0.0);
        self.high_res_grab_grace_ms = clamp_finite(self.high_res_grab_grace_ms, 0.0, 2000.0, 0.0);
        self.edge_scroll_zone_px = clamp_finite(self.edge_scroll_zone_px, 1.0, 500.0, 40.0);
        self.edge_scroll_max_notches_per_sec =
            clamp_finite(self.edge_scroll_max_notches_per_sec, 0.1, 30.0, 5.0);
        self.precise_scroll_multiplier =
            clamp_finite(self.precise_scroll_multiplier, 0.05, 2.0, 0.35);
        self.quick_scroll_multiplier = clamp_finite(self.quick_scroll_multiplier, 1.0, 10.0, 2.5);
        if let Some(cap) = self.max_speed_px_s {
            // The V3 engine floors the effective cap at 600 px/s (matches the
            // v1.41 slider minimum); keep the stored value consistent.
            self.max_speed_px_s = Some(clamp_finite(cap, 600.0, 100_000.0, 5000.0));
        }
        if self.hotkey_accelerator.trim().is_empty() {
            self.hotkey_accelerator = "Ctrl+Alt+S".to_owned();
        }
        if self.active_profile.trim().is_empty() {
            self.active_profile = DEFAULT_PROFILE_ID.to_owned();
        }
        // De-duplicate process-name lists while preserving order.
        dedup_keys(&mut self.excluded_apps);
        dedup_keys(&mut self.discrete_wheel_apps);
        dedup_keys(&mut self.game_mode_known_apps);
        dedup_keys(&mut self.vertical_to_horizontal_apps);
        // Profile references: keep the disabled sentinel and IDs that exist in
        // `profiles`; drop bindings that point at a deleted/unknown profile and
        // canonicalize app_profiles keys. Apply the same reference check to
        // monitor and app+monitor bindings so stale IDs cannot linger.
        let known: std::collections::BTreeSet<String> =
            self.profiles.iter().map(|p| p.id.clone()).collect();
        let known_ref = |id: &str| id == PROFILE_DISABLED || known.contains(id);
        let old = std::mem::take(&mut self.app_profiles);
        for (key, value) in old {
            let canonical = canonical_process_key(&key);
            if canonical.is_empty() || !known_ref(&value) {
                continue;
            }
            self.app_profiles.entry(canonical).or_insert(value);
        }
        self.monitor_profiles.retain(|m| known_ref(&m.profile_id));
        for monitor in &mut self.monitor_profiles {
            monitor.device_name = monitor.device_name.trim().to_owned();
        }
        for profile in &mut self.profiles {
            sanitize_profile(profile);
        }
        for device in &mut self.device_profiles {
            device.device_key = device.device_key.trim().to_lowercase();
            if let Some(v) = device.step_size_px {
                device.step_size_px = Some(clamp_finite(v, 10.0, 500.0, 144.0));
            }
            if let Some(v) = device.speed_multiplier {
                device.speed_multiplier = Some(clamp_finite(v, 0.1, 5.0, 1.0));
            }
            if let Some(v) = device.animation_time_ms {
                device.animation_time_ms = Some(clamp_finite(v, 50.0, 1500.0, 220.0));
            }
            if let Some(v) = device.high_res_threshold {
                device.high_res_threshold = Some(clamp_finite(v, 1.0, 120.0, 30.0));
            }
            if let Some(v) = device.high_res_soft_knee_boost {
                device.high_res_soft_knee_boost = Some(clamp_finite(v, 0.0, 4.0, 0.0));
            }
            if let Some(v) = device.high_res_grab_grace_ms {
                device.high_res_grab_grace_ms = Some(clamp_finite(v, 0.0, 2000.0, 0.0));
            }
        }
        // Keep only app-monitor bindings with non-empty keys and a known
        // profile reference.
        self.app_monitor_profiles.retain(|p| {
            !canonical_process_key(&p.process_name).is_empty()
                && !p.device_name.trim().is_empty()
                && known_ref(&p.profile_id)
        });
        for binding in &mut self.app_monitor_profiles {
            binding.process_name = canonical_process_key(&binding.process_name);
            binding.device_name = binding.device_name.trim().to_owned();
        }
    }

    /// Find the app-level assignment for a process, tolerating legacy keys with
    /// or without `.exe` and mixed case. `sanitize()` canonicalises keys, so
    /// the direct map lookup is the normal path; the fallback only runs for
    /// unsanitized/legacy configs.
    pub fn app_profile_entry(&self, process_name: &str) -> Option<&str> {
        let wanted = canonical_process_key(process_name);
        if wanted.is_empty() {
            return None;
        }
        self.app_profiles
            .get(&wanted)
            .map(String::as_str)
            .or_else(|| {
                self.app_profiles
                    .iter()
                    .find(|(key, _)| canonical_process_key(key) == wanted)
                    .map(|(_, value)| value.as_str())
            })
    }

    pub fn set_app_profile(&mut self, process_name: &str, profile_id: &str) {
        let key = canonical_process_key(process_name);
        if key.is_empty() {
            return;
        }
        // Remove alias keys that canonicalize to the same process.
        let aliases: Vec<String> = self
            .app_profiles
            .keys()
            .filter(|k| canonical_process_key(k) == key)
            .cloned()
            .collect();
        for alias in aliases {
            self.app_profiles.remove(&alias);
        }
        self.app_profiles.insert(key, profile_id.to_owned());
    }

    pub fn remove_app_profile(&mut self, process_name: &str) {
        let wanted = canonical_process_key(process_name);
        self.app_profiles
            .retain(|key, _| canonical_process_key(key) != wanted);
    }

    pub fn remove_app_monitor_profile(&mut self, process_name: &str, device_name: &str) {
        let wanted = canonical_process_key(process_name);
        self.app_monitor_profiles.retain(|p| {
            !(canonical_process_key(&p.process_name) == wanted
                && p.device_name.eq_ignore_ascii_case(device_name))
        });
    }

    pub fn profile_by_id(&self, id: &str) -> Option<&ScrollProfile> {
        self.profiles.iter().find(|p| p.id == id)
    }

    pub fn profile_by_id_mut(&mut self, id: &str) -> Option<&mut ScrollProfile> {
        self.profiles.iter_mut().find(|p| p.id == id)
    }

    pub fn remove_profile(&mut self, id: &str) {
        self.profiles.retain(|p| p.id != id);
        self.app_profiles.retain(|_, value| value != id);
        self.monitor_profiles.retain(|m| m.profile_id != id);
        self.app_monitor_profiles.retain(|m| m.profile_id != id);
    }

    pub fn is_game(&self, process_name: &str) -> bool {
        if !self.game_mode_enabled {
            return false;
        }
        let wanted = canonical_process_key(process_name);
        self.game_mode_known_apps
            .iter()
            .any(|game| canonical_process_key(game) == wanted)
    }

    pub fn is_excluded(&self, process_name: &str) -> bool {
        let wanted = canonical_process_key(process_name);
        self.excluded_apps
            .iter()
            .any(|excluded| canonical_process_key(excluded) == wanted)
    }

    pub fn is_discrete_wheel_app(&self, process_name: &str) -> bool {
        let wanted = canonical_process_key(process_name);
        self.discrete_wheel_apps
            .iter()
            .any(|app| canonical_process_key(app) == wanted)
    }

    pub fn converts_vertical_to_horizontal(&self, process_name: &str) -> bool {
        let wanted = canonical_process_key(process_name);
        self.vertical_to_horizontal_apps
            .iter()
            .any(|app| canonical_process_key(app) == wanted)
    }
}

fn sanitize_profile(profile: &mut ScrollProfile) {
    profile.step_size_px = clamp_finite(profile.step_size_px, 10.0, 500.0, 144.0);
    profile.animation_time_ms = clamp_finite(profile.animation_time_ms, 50.0, 1500.0, 220.0);
    profile.acceleration_max = clamp_finite(profile.acceleration_max, 1.0, 20.0, 10.0);
    profile.max_velocity = clamp_finite(profile.max_velocity, 5.0, 50.0, 20.0);
    profile.tail_to_head_ratio = clamp_finite(profile.tail_to_head_ratio, 1.0, 20.0, 5.0);
    profile.zoom_sensitivity = clamp_finite(profile.zoom_sensitivity, 0.25, 4.0, 1.0);
    profile.high_res_soft_knee_boost =
        clamp_finite(profile.high_res_soft_knee_boost, 0.0, 4.0, 0.0);
    profile.high_res_grab_grace_ms = clamp_finite(profile.high_res_grab_grace_ms, 0.0, 2000.0, 0.0);
    if let Some(cap) = profile.max_speed_px_s {
        profile.max_speed_px_s = Some(clamp_finite(cap, 600.0, 100_000.0, 5000.0));
    }
}

fn clamp_finite(value: f64, min: f64, max: f64, fallback: f64) -> f64 {
    if !value.is_finite() {
        fallback
    } else {
        value.clamp(min, max)
    }
}

fn dedup_keys(values: &mut Vec<String>) {
    let mut seen = std::collections::BTreeSet::new();
    values.retain(|value| {
        let key = canonical_process_key(value);
        !key.is_empty() && seen.insert(key)
    });
}

/// Normalize a process name for matching across config generations:
/// lowercase basename with `.exe` stripped. "Chrome.EXE", "chrome" and
/// `C:\Program Files\...\chrome.exe` all become "chrome".
pub fn canonical_process_key(name: &str) -> String {
    let trimmed = name.trim().trim_matches('"');
    let base = trimmed
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(trimmed)
        .to_ascii_lowercase();
    base.strip_suffix(".exe").unwrap_or(&base).to_owned()
}

/// Human-readable process name with `.exe` restored for display.
pub fn display_process_name(name: &str) -> String {
    let key = canonical_process_key(name);
    if key.is_empty() {
        return String::new();
    }
    format!("{key}.exe")
}

/// Parse a hotkey accelerator such as `Ctrl+Alt+S` into a virtual key and
/// modifier flags. Supports Ctrl, Alt, Shift, Win and A-Z, 0-9, F1-F24. At
/// least one modifier is required, except for bare F1-F24 function keys.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParsedHotkey {
    pub ctrl: bool,
    pub alt: bool,
    pub shift: bool,
    pub win: bool,
    pub vk: u32,
}

impl ParsedHotkey {
    pub fn to_accelerator(&self) -> String {
        let mut parts = Vec::new();
        if self.ctrl {
            parts.push("Ctrl".to_owned());
        }
        if self.alt {
            parts.push("Alt".to_owned());
        }
        if self.shift {
            parts.push("Shift".to_owned());
        }
        if self.win {
            parts.push("Win".to_owned());
        }
        parts.push(vk_to_name(self.vk));
        parts.join("+")
    }
}

pub fn parse_hotkey(accelerator: &str) -> Option<ParsedHotkey> {
    let mut ctrl = false;
    let mut alt = false;
    let mut shift = false;
    let mut win = false;
    let mut vk = None;
    for raw in accelerator.split('+') {
        let part = raw.trim();
        if part.is_empty() {
            continue;
        }
        match part.to_ascii_lowercase().as_str() {
            "ctrl" | "control" => ctrl = true,
            "alt" => alt = true,
            "shift" => shift = true,
            "win" | "super" | "meta" => win = true,
            other => {
                let key = parse_vk(other)?;
                if vk.is_some() {
                    return None;
                }
                vk = Some(key);
            }
        }
    }
    let vk = vk?;
    // A global hotkey without a modifier would swallow that key system-wide.
    // Match the UI recorder: require Ctrl/Alt/Shift/Win, except that bare
    // function keys (F1-F24) remain allowed.
    let function_key = (0x70..=0x87).contains(&vk);
    if !ctrl && !alt && !shift && !win && !function_key {
        return None;
    }
    Some(ParsedHotkey {
        ctrl,
        alt,
        shift,
        win,
        vk,
    })
}

fn parse_vk(name: &str) -> Option<u32> {
    if name.len() == 1 {
        let ch = name.chars().next()?.to_ascii_uppercase();
        if ch.is_ascii_alphanumeric() {
            return Some(ch as u32);
        }
        return None;
    }
    if let Some(rest) = name.strip_prefix('f') {
        if let Ok(n) = rest.parse::<u32>() {
            if (1..=24).contains(&n) {
                return Some(0x70 + (n - 1));
            }
        }
    }
    match name {
        "space" => Some(0x20),
        "tab" => Some(0x09),
        "enter" | "return" => Some(0x0D),
        "esc" | "escape" => Some(0x1B),
        "backspace" => Some(0x08),
        "insert" => Some(0x2D),
        "delete" | "del" => Some(0x2E),
        "home" => Some(0x24),
        "end" => Some(0x23),
        "pageup" | "pgup" => Some(0x21),
        "pagedown" | "pgdn" => Some(0x22),
        "left" => Some(0x25),
        "up" => Some(0x26),
        "right" => Some(0x27),
        "down" => Some(0x28),
        "printscreen" | "prtsc" => Some(0x2C),
        "pause" => Some(0x13),
        _ => None,
    }
}

pub fn vk_to_name(vk: u32) -> String {
    match vk {
        0x30..=0x39 | 0x41..=0x5A => char::from_u32(vk)
            .map(|c| c.to_string())
            .unwrap_or_default(),
        0x70..=0x87 => format!("F{}", vk - 0x70 + 1),
        0x20 => "Space".to_owned(),
        0x09 => "Tab".to_owned(),
        0x0D => "Enter".to_owned(),
        0x1B => "Esc".to_owned(),
        0x08 => "Backspace".to_owned(),
        0x2D => "Insert".to_owned(),
        0x2E => "Delete".to_owned(),
        0x24 => "Home".to_owned(),
        0x23 => "End".to_owned(),
        0x21 => "PageUp".to_owned(),
        0x22 => "PageDown".to_owned(),
        0x25 => "Left".to_owned(),
        0x26 => "Up".to_owned(),
        0x27 => "Right".to_owned(),
        0x28 => "Down".to_owned(),
        0x2C => "PrintScreen".to_owned(),
        0x13 => "Pause".to_owned(),
        other => format!("VK{other:02X}"),
    }
}

#[cfg(test)]
mod tests {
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
}
