//! On-disk settings schema (schema version 3), compatible with the Tauri
//! v1.41 `settings.json` in `%APPDATA%\SmoothScroll\SmoothScroll\config`.
//!
//! The structs intentionally keep unknown JSON fields (via `extra`) so a
//! config written by a newer/older build is not silently destroyed: top-level
//! unknown keys live in [`AppSettings::extra`], and every nested settings
//! object ([`MotionOptions`], [`ModifierPassthrough`], [`ScrollProfile`],
//! [`DeviceProfile`], [`MonitorProfile`], [`AppMonitorProfile`]) has its own
//! flattened `extra` map. Known enum values that a build does not recognise
//! fall back to the field default instead of failing the load.
//!
//! Duplicate JSON keys follow serde's standard behaviour: a duplicated known
//! field fails deserialization (the app treats the file as corrupt), while a
//! duplicated unknown key is last-wins in the matching `extra` map. Missing
//! fields take their documented defaults.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::collections::BTreeMap;
use std::fmt;

pub const CURRENT_SCHEMA_VERSION: u32 = 3;
/// Version of the built-in scroll defaults. Configs written before the presets
/// were removed (version 0), the first Legacy-based default (version 1), and
/// the first Physics-only default (version 2) are migrated once; version 3
/// (the short-lived WeChat pass-through default) is reverted to Physics in
/// version 4; see [`AppSettings::migrate_default_style`].
pub const CURRENT_STYLE_VERSION: u32 = 6;
pub const DEFAULT_PROFILE_ID: &str = "default";
/// Default global-hotkey accelerator. An empty accelerator is valid and means
/// "no global hotkey" (the platform unregisters and the UI shows it disabled).
pub const DEFAULT_HOTKEY_ACCELERATOR: &str = "Ctrl+Alt+S";
/// Value stored in `app_profiles` to disable smoothing for an app.
pub const PROFILE_DISABLED: &str = "__disabled__";
/// Sentinel used by the UI for "all monitors" when assigning an app profile.
pub const ALL_MONITORS: &str = "__all__";
/// Minimum effective `max_speed_px_s` measured from the shipped v1.41
/// frontend + WASM: the slider starts at 600 px/s and the engine clamps any
/// positive cap below 600 up to 600. Caps 100/300/500/550/590/600 all emit
/// exactly 5 units per 120 Hz frame (15 at 25 ms, 30 at 50 ms, 600 px/s);
/// 601+ scale with the configured value (601 -> 1111 rows vs 1113 for 600 on
/// rolling 12x-120@50 ms). Zero, negative and non-finite values are
/// "unlimited" (`None`), matching the WASM; `sanitize` normalises them to
/// `None` instead of turning them into a 600 px/s cap.
pub const MIN_SPEED_CAP_PX_S: f64 = 600.0;
/// Largest `max_speed_px_s` persisted by `sanitize`; higher positive values
/// clamp here (the UI slider tops out well below this, so only hand-edited
/// configs reach the limit).
pub const MAX_SPEED_CAP_PX_S: f64 = 100_000.0;

/// Supported `animation_time_ms` range, shared by `sanitize` (global, profile
/// and device fields), the engine boundary clamp and the UI sliders.
///
/// The engine clamp to `10..=2000` is pinned by the recorded oracle vectors
/// `legacy_time_T1_clamped_to_10` (T=1 -> 10) and
/// `legacy_time_T3000_clamped_to_2000` (T=3000 -> 2000), and the UI sliders
/// already expose `10..=2000`. `sanitize` previously clamped to `50..=1500`,
/// so hand-edited/Tauri configs with 10-40 ms or 1510-2000 ms were silently
/// changed on load and the UI slider had unreachable ends; the range is now
/// unified on the engine/oracle contract.
pub const MIN_ANIMATION_TIME_MS: f64 = 10.0;
/// Upper end of the supported `animation_time_ms` range (see
/// [`MIN_ANIMATION_TIME_MS`]).
pub const MAX_ANIMATION_TIME_MS: f64 = 2000.0;
/// Finite fallback for non-finite `animation_time_ms`, shared by `sanitize`
/// and the engine boundary guard so both always agree (a hand-built
/// `EffectiveConfig` with a NaN/inf duration cannot wedge the engine).
pub const ANIMATION_TIME_FALLBACK_MS: f64 = 220.0;

/// Clamp `animation_time_ms` into
/// [`MIN_ANIMATION_TIME_MS`]..=[`MAX_ANIMATION_TIME_MS`], falling back to
/// [`ANIMATION_TIME_FALLBACK_MS`] for NaN/±inf.
///
/// `sanitize` (global, profile and device fields) and the engine's event
/// boundary both call this, so the persisted value and the value the engine
/// executes are always the same. The engine additionally guards hand-built
/// `EffectiveConfig`s that never went through `sanitize`.
pub fn sanitize_animation_time_ms(value: f64) -> f64 {
    clamp_finite(
        value,
        MIN_ANIMATION_TIME_MS,
        MAX_ANIMATION_TIME_MS,
        ANIMATION_TIME_FALLBACK_MS,
    )
}

// The single built-in default feel: an Apple/iOS-style inertial Physics glide
// at 1 px output precision, refined after the style-v5 experiment. The 400 ms
// response follows Apple's 0.3-0.4 s interface-spring guidance while keeping
// the UIScrollView-style exponential tail; 120 px is the canonical wheel notch
// (matching macOS smooth-wheel defaults); acceleration_max 2.5 gives the ~2x
// fast-spin gain of Mac Mouse Fix's Medium speed; flick momentum adds the
// trackpad-like inertia tail after a quick flick. At 160 Hz one notch glides
// over 53 frames with a 4 px maximum step and ~381 ms settle.
// See `docs/research/xiaomi-feel.md`.
pub const DEFAULT_STYLE_STEP_PX: f64 = 120.0;
pub const DEFAULT_STYLE_ANIMATION_MS: f64 = 400.0;
pub const DEFAULT_STYLE_MAX_VELOCITY: f64 = 20.0;
pub const DEFAULT_STYLE_ACCELERATION_MAX: f64 = 2.5;
pub const DEFAULT_STYLE_TAIL_RATIO: f64 = 5.0;
pub const DEFAULT_STYLE_PHYSICS: bool = true;
pub const DEFAULT_STYLE_FLICK_MOMENTUM: bool = true;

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
    /// A stock v2/v3/v4 Physics default (144/260/20/4) was upgraded to the
    /// current Apple/iOS inertial default.
    pub upgraded_apple_default: bool,
    /// The style-v5 Apple default (144/500/15/1.5) was upgraded to the refined
    /// style-v6 default (120/400/20/2.5 + flick momentum).
    pub upgraded_v5_default: bool,
}

/// Feel sliders of style version 1 (the first preset-free default).
const V1_DEFAULT_STYLE: [f64; 4] = [144.0, 190.0, 20.0, 8.0];

/// Feel sliders of style version 3 (the Physics default that briefly shipped
/// with the built-in WeChat pass-through binding). Historical values: the
/// current default may move on, so keep the literals fixed. Style v2/v4 shared
/// these same four stock sliders.
const V3_DEFAULT_STYLE: [f64; 4] = [144.0, 260.0, 20.0, 4.0];

/// Feel sliders of style version 5 (the first Apple/iOS inertial default).
const V5_DEFAULT_STYLE: [f64; 4] = [144.0, 500.0, 15.0, 1.5];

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
    /// Unknown fields from newer/older configs, flattened into the same JSON
    /// object and preserved across round-trips and resets.
    #[serde(flatten, default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<String, serde_json::Value>,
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
            extra: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ModifierPassthrough {
    pub ctrl: bool,
    pub alt: bool,
    pub clear_inertia_on_press: bool,
    /// Unknown fields from newer/older configs, flattened into the same JSON
    /// object and preserved across round-trips and resets.
    #[serde(flatten, default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<String, serde_json::Value>,
}

impl Default for ModifierPassthrough {
    fn default() -> Self {
        Self {
            ctrl: false,
            alt: false,
            clear_inertia_on_press: true,
            extra: BTreeMap::new(),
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
    /// Unknown fields from newer/older configs, flattened into the same JSON
    /// object and preserved across round-trips and sanitisation.
    #[serde(flatten, default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<String, serde_json::Value>,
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
    /// Profile override of the global speed cap; same semantics as
    /// [`AppSettings::max_speed_px_s`] (`None`/non-positive = unlimited).
    pub max_speed_px_s: Option<f64>,
    pub high_res_soft_knee_boost: f64,
    pub high_res_grab_grace_ms: f64,
    /// Unknown fields from newer/older configs, flattened into the same JSON
    /// object and preserved across round-trips and sanitisation.
    #[serde(flatten, default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<String, serde_json::Value>,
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
            extra: BTreeMap::new(),
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct MonitorProfile {
    pub device_name: String,
    pub friendly_name: String,
    pub profile_id: String,
    /// Unknown fields from newer/older configs, flattened into the same JSON
    /// object and preserved across round-trips and sanitisation.
    #[serde(flatten, default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<String, serde_json::Value>,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AppMonitorProfile {
    pub process_name: String,
    pub device_name: String,
    pub friendly_name: String,
    pub profile_id: String,
    /// Unknown fields from newer/older configs, flattened into the same JSON
    /// object and preserved across round-trips and sanitisation.
    #[serde(flatten, default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<String, serde_json::Value>,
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
    /// Reserved / inert for v1.41 schema compatibility: persisted by older
    /// builds, but neither the router nor the engine consumes it (there is no
    /// vertical/horizontal direction-sync implementation in the native app).
    /// Kept so existing configs round-trip unchanged.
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
    /// Reserved / inert: v1.41 persisted five edge-scroll keys (older builds
    /// had UI for them), but the native rewrite has no edge-scroll feature and
    /// nothing in `routing`/`engine` reads them. `sanitize` still clamps the
    /// numeric fields so written configs stay in range; the keys are kept
    /// purely so existing/newer configs round-trip without data loss.
    pub edge_scroll_enabled: bool,
    /// Reserved / inert (see `edge_scroll_enabled`); clamped by `sanitize`.
    pub edge_scroll_zone_px: f64,
    /// Reserved / inert (see `edge_scroll_enabled`); clamped by `sanitize`.
    pub edge_scroll_max_notches_per_sec: f64,
    /// Reserved / inert (see `edge_scroll_enabled`).
    pub edge_scroll_modifier_required: bool,
    /// Reserved / inert (see `edge_scroll_enabled`).
    pub edge_scroll_modifier: String,
    pub touchpad_smoothing_enabled: bool,
    pub touchpad_pixel_multiplier: f64,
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
    /// Reserved / inert: profiles are selected per app/monitor/global by
    /// routing; there is no active-profile selection and `profiles` is not
    /// seeded with a `default` entry, so this value is never resolved to a
    /// profile. `sanitize` only trims it and normalises an empty value to
    /// [`DEFAULT_PROFILE_ID`] so the persisted key stays non-empty; it is
    /// deliberately not validated against or pruned by `profiles` (old
    /// configs may name a stale profile and nothing consumes the value).
    pub active_profile: String,
    pub coast_brake_on_reversal: bool,
    /// Peak output speed cap in px/s. `None` is unlimited; zero, negative and
    /// non-finite values are also treated as unlimited and normalised to
    /// `None` by `sanitize`; positive caps are stored clamped to
    /// [`MIN_SPEED_CAP_PX_S`]..=[`MAX_SPEED_CAP_PX_S`].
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
                flick_momentum: DEFAULT_STYLE_FLICK_MOMENTUM,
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
            hotkey_accelerator: DEFAULT_HOTKEY_ACCELERATOR.to_owned(),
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
        // Reset the known feel switches in `motion_options` but keep unknown
        // nested fields from newer/older configs (S-1): migrations replace the
        // object, they must not drop forward-compatible data.
        let motion_extra = std::mem::take(&mut self.motion_options.extra);
        self.motion_options = MotionOptions {
            precision: Precision::Unit,
            physics: DEFAULT_STYLE_PHYSICS,
            flick_momentum: DEFAULT_STYLE_FLICK_MOMENTUM,
            ..MotionOptions::default()
        };
        self.motion_options.extra = motion_extra;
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

    /// True for the stock v2/v3/v4 Physics default: 144/260/20/4, QuinticOut,
    /// Fine output, horizontal smoothing + compositor pacing on, V3 active on
    /// the Windows/SmoothPulses path with safety mode off and the optional
    /// V3-native flags off. Used to upgrade the stock feel to the style-v5
    /// Apple/iOS inertial default and, for v3, to drop the built-in
    /// `weixin -> Disabled` binding (a customised config keeps both).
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

    /// True for the style-version-5 Apple default (144/500/15/1.5, no flick
    /// momentum): the stock v5 config is upgraded to the refined style-v6
    /// parameters while custom configs keep their values.
    fn matches_v5_default_style(&self) -> bool {
        let current = [
            self.step_size_px,
            self.animation_time_ms,
            self.max_velocity,
            self.acceleration_max,
        ];
        V5_DEFAULT_STYLE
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
    /// feel, from the first (Legacy 144/190/20/8) default and from the stock
    /// v2/v3/v4 Physics default (144/260/20/4) to the current Apple/iOS-style
    /// inertial Physics default (144/500/15/1.5). Configs whose four feel
    /// sliders exactly match one of the removed presets, the version-1 default,
    /// or the stock v4 Physics tuning are switched; custom hand-tuned values
    /// are left untouched. Version-3 configs that still match the stock v3
    /// default feel lose the default WeChat pass-through binding (v4 revert);
    /// custom v3 configs keep it. The style version marker is bumped either
    /// way.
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
        // v3's default WeChat pass-through was reverted: native WeChat scroll
        // did not fix the 公众号 list and felt worse than Physics elsewhere.
        // Only drop the binding when the feel is still the stock v3 default;
        // a customised v3 config keeps it so a manual Disabled assignment is
        // not silently lost.
        let stock_v3 = previous == 3 && self.matches_v3_default_style();
        let upgraded_apple_default =
            (2..=4).contains(&previous) && replaced.is_none() && self.matches_v3_default_style();
        let upgraded_v5_default = previous == 5 && self.matches_v5_default_style();
        if replaced.is_some()
            || upgraded_previous_default
            || upgraded_apple_default
            || upgraded_v5_default
        {
            self.apply_default_style();
        } else {
            self.style_default_version = CURRENT_STYLE_VERSION;
        }
        let removed_passthrough_apps = stock_v3 && self.remove_default_wechat_passthrough();
        StyleMigration {
            changed: true,
            replaced_preset: replaced,
            upgraded_previous_default,
            removed_passthrough_apps,
            upgraded_apple_default,
            upgraded_v5_default,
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
        self.animation_time_ms = sanitize_animation_time_ms(self.animation_time_ms);
        self.acceleration_max = clamp_finite(self.acceleration_max, 1.0, 20.0, 10.0);
        self.max_velocity = clamp_finite(self.max_velocity, 5.0, 50.0, 20.0);
        self.tail_to_head_ratio = clamp_finite(self.tail_to_head_ratio, 1.0, 20.0, 5.0);
        self.zoom_sensitivity = clamp_finite(self.zoom_sensitivity, 0.25, 4.0, 1.0);
        self.touchpad_pixel_multiplier =
            clamp_finite(self.touchpad_pixel_multiplier, 0.5, 3.0, 1.0);
        // Removed in 2.0.0 (the UI control and engine consumer are gone); drop
        // the legacy key from preserved unknown fields so it does not linger
        // in rewritten settings.json files.
        self.extra.remove("touchpad_acceleration_factor");
        self.high_res_soft_knee_boost = clamp_finite(self.high_res_soft_knee_boost, 0.0, 4.0, 0.0);
        self.high_res_grab_grace_ms = clamp_finite(self.high_res_grab_grace_ms, 0.0, 2000.0, 0.0);
        self.edge_scroll_zone_px = clamp_finite(self.edge_scroll_zone_px, 1.0, 500.0, 40.0);
        self.edge_scroll_max_notches_per_sec =
            clamp_finite(self.edge_scroll_max_notches_per_sec, 0.1, 30.0, 5.0);
        self.precise_scroll_multiplier =
            clamp_finite(self.precise_scroll_multiplier, 0.05, 2.0, 0.35);
        self.quick_scroll_multiplier = clamp_finite(self.quick_scroll_multiplier, 1.0, 10.0, 2.5);
        // `max_speed_px_s`: zero, negative and non-finite mean "unlimited"
        // (`None`), matching the engine/WASM contract (see
        // `MIN_SPEED_CAP_PX_S`); positive caps clamp to the supported range.
        // Previously 0/negative became a 600 px/s cap only on the sanitize
        // path, so the persisted value disagreed with the engine.
        self.max_speed_px_s = sanitize_speed_cap(self.max_speed_px_s);
        // Hotkey accelerator: an empty value intentionally disables the global
        // hotkey (the platform treats empty as "unregister"; the UI Clear
        // button writes an empty string). Any non-empty value must parse,
        // must not be a Windows-reserved chord (Ctrl+Alt+Del, bare F12 or
        // Shift+F12), and is stored in canonical order/spelling; otherwise
        // fall back to the default so settings never persist an accelerator
        // the platform cannot register.
        let hotkey = self.hotkey_accelerator.trim();
        if hotkey.is_empty() {
            self.hotkey_accelerator.clear();
        } else if let Some(parsed) = parse_hotkey(hotkey) {
            self.hotkey_accelerator = parsed.to_accelerator();
        } else {
            self.hotkey_accelerator = DEFAULT_HOTKEY_ACCELERATOR.to_owned();
        }
        // `active_profile` is inert (see the field docs); only normalise it so
        // the persisted value stays non-empty.
        self.active_profile = self.active_profile.trim().to_owned();
        if self.active_profile.is_empty() {
            self.active_profile = DEFAULT_PROFILE_ID.to_owned();
        }
        // De-duplicate process-name lists while preserving order.
        dedup_keys(&mut self.excluded_apps);
        dedup_keys(&mut self.discrete_wheel_apps);
        dedup_keys(&mut self.game_mode_known_apps);
        dedup_keys(&mut self.vertical_to_horizontal_apps);
        // Profile-ID hygiene: trim IDs, drop profiles carrying an empty ID or
        // the reserved `__disabled__` sentinel (which is an assignment value,
        // never a profile), and keep only the first profile for duplicate IDs.
        // First-wins matches `profile_by_id`/routing, so existing bindings
        // resolve to the same profile before and after sanitising.
        let mut seen_profile_ids = std::collections::BTreeSet::new();
        self.profiles.retain_mut(|profile| {
            profile.id = profile.id.trim().to_owned();
            if profile.id.is_empty() || profile.id == PROFILE_DISABLED {
                return false;
            }
            if !seen_profile_ids.insert(profile.id.clone()) {
                return false;
            }
            sanitize_profile(profile);
            true
        });
        // Profile references: keep the disabled sentinel and IDs that exist in
        // `profiles`; drop bindings that point at a deleted/unknown/invalid
        // profile and canonicalize app_profiles keys. Bindings are trimmed
        // like profile IDs so a padded hand-edited ID still resolves. Apply
        // the same reference check to monitor and app+monitor bindings so
        // stale IDs cannot linger.
        let known: std::collections::BTreeSet<String> =
            self.profiles.iter().map(|p| p.id.clone()).collect();
        let known_ref = |id: &str| id == PROFILE_DISABLED || known.contains(id);
        let old = std::mem::take(&mut self.app_profiles);
        for (key, value) in old {
            let canonical = canonical_process_key(&key);
            let value = value.trim();
            if canonical.is_empty() || !known_ref(value) {
                continue;
            }
            self.app_profiles
                .entry(canonical)
                .or_insert_with(|| value.to_owned());
        }
        self.monitor_profiles
            .retain(|m| !m.device_name.trim().is_empty() && known_ref(m.profile_id.trim()));
        for monitor in &mut self.monitor_profiles {
            monitor.device_name = monitor.device_name.trim().to_owned();
            monitor.profile_id = monitor.profile_id.trim().to_owned();
        }
        // Device profiles are keyed by their normalised `device_key`: drop
        // entries with an empty key and de-duplicate preserving the first
        // entry (routing uses a first-match scan).
        let mut seen_device_keys = std::collections::BTreeSet::new();
        self.device_profiles.retain_mut(|device| {
            device.device_key = device.device_key.trim().to_lowercase();
            if device.device_key.is_empty() {
                return false;
            }
            if !seen_device_keys.insert(device.device_key.clone()) {
                return false;
            }
            if let Some(v) = device.step_size_px {
                device.step_size_px = Some(clamp_finite(v, 10.0, 500.0, 144.0));
            }
            if let Some(v) = device.speed_multiplier {
                device.speed_multiplier = Some(clamp_finite(v, 0.1, 5.0, 1.0));
            }
            if let Some(v) = device.animation_time_ms {
                device.animation_time_ms = Some(sanitize_animation_time_ms(v));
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
            true
        });
        // Keep only app-monitor bindings with non-empty keys/names and a
        // known profile reference, de-duplicating by (process, device) while
        // preserving the first entry (routing matches case-insensitively and
        // uses the first match).
        let mut seen_app_monitor = std::collections::BTreeSet::new();
        self.app_monitor_profiles.retain_mut(|binding| {
            binding.process_name = canonical_process_key(&binding.process_name);
            binding.device_name = binding.device_name.trim().to_owned();
            binding.profile_id = binding.profile_id.trim().to_owned();
            if binding.process_name.is_empty()
                || binding.device_name.is_empty()
                || !known_ref(&binding.profile_id)
            {
                return false;
            }
            let key = (
                binding.process_name.clone(),
                binding.device_name.to_ascii_lowercase(),
            );
            seen_app_monitor.insert(key)
        });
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

    /// Look up a profile by ID.
    ///
    /// Empty/whitespace IDs and the reserved [`PROFILE_DISABLED`] sentinel
    /// never match a profile (the sentinel is an assignment value, not a
    /// profile); unsanitised IDs are compared trimmed, matching what
    /// `sanitize()` stores. For duplicate IDs the first profile wins, which is
    /// also the deterministic profile `sanitize()` keeps.
    pub fn profile_by_id(&self, id: &str) -> Option<&ScrollProfile> {
        let id = id.trim();
        if id.is_empty() || id == PROFILE_DISABLED {
            return None;
        }
        self.profiles.iter().find(|p| p.id.trim() == id)
    }

    pub fn profile_by_id_mut(&mut self, id: &str) -> Option<&mut ScrollProfile> {
        let id = id.trim();
        if id.is_empty() || id == PROFILE_DISABLED {
            return None;
        }
        self.profiles.iter_mut().find(|p| p.id.trim() == id)
    }

    /// Remove a profile and every binding that references it. The reserved
    /// [`PROFILE_DISABLED`] sentinel and empty IDs are not profiles, so they
    /// are ignored instead of deleting unrelated/disabled bindings.
    pub fn remove_profile(&mut self, id: &str) {
        let id = id.trim();
        if id.is_empty() || id == PROFILE_DISABLED {
            return;
        }
        self.profiles.retain(|p| p.id.trim() != id);
        self.app_profiles.retain(|_, value| value.trim() != id);
        self.monitor_profiles.retain(|m| m.profile_id.trim() != id);
        self.app_monitor_profiles
            .retain(|m| m.profile_id.trim() != id);
    }

    pub fn is_game(&self, process_name: &str) -> bool {
        if !self.game_mode_enabled {
            return false;
        }
        process_list_contains(&self.game_mode_known_apps, process_name)
    }

    pub fn is_excluded(&self, process_name: &str) -> bool {
        process_list_contains(&self.excluded_apps, process_name)
    }

    pub fn is_discrete_wheel_app(&self, process_name: &str) -> bool {
        process_list_contains(&self.discrete_wheel_apps, process_name)
    }

    pub fn converts_vertical_to_horizontal(&self, process_name: &str) -> bool {
        process_list_contains(&self.vertical_to_horizontal_apps, process_name)
    }
}

fn sanitize_profile(profile: &mut ScrollProfile) {
    profile.step_size_px = clamp_finite(profile.step_size_px, 10.0, 500.0, 144.0);
    profile.animation_time_ms = sanitize_animation_time_ms(profile.animation_time_ms);
    profile.acceleration_max = clamp_finite(profile.acceleration_max, 1.0, 20.0, 10.0);
    profile.max_velocity = clamp_finite(profile.max_velocity, 5.0, 50.0, 20.0);
    profile.tail_to_head_ratio = clamp_finite(profile.tail_to_head_ratio, 1.0, 20.0, 5.0);
    profile.zoom_sensitivity = clamp_finite(profile.zoom_sensitivity, 0.25, 4.0, 1.0);
    profile.high_res_soft_knee_boost =
        clamp_finite(profile.high_res_soft_knee_boost, 0.0, 4.0, 0.0);
    profile.high_res_grab_grace_ms = clamp_finite(profile.high_res_grab_grace_ms, 0.0, 2000.0, 0.0);
    profile.max_speed_px_s = sanitize_speed_cap(profile.max_speed_px_s);
}

/// Normalise a `max_speed_px_s` value: `None` stays `None`; zero, negative and
/// non-finite values mean "unlimited" and become `None` (matching
/// [`crate::engine::effective_speed_cap`] / the WASM contract); a positive cap
/// clamps to [`MIN_SPEED_CAP_PX_S`]..=[`MAX_SPEED_CAP_PX_S`].
fn sanitize_speed_cap(cap: Option<f64>) -> Option<f64> {
    cap.filter(|c| c.is_finite() && *c > 0.0)
        .map(|c| c.clamp(MIN_SPEED_CAP_PX_S, MAX_SPEED_CAP_PX_S))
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
    canonical_process_key_cow(name).into_owned()
}

/// Borrowing form of [`canonical_process_key`]: returns a borrowed slice when
/// the canonical key is already lowercase (the common hook-path case, no
/// allocation) and only allocates to lowercase names that contain ASCII
/// uppercase. Semantics are identical to [`canonical_process_key`].
pub fn canonical_process_key_cow(name: &str) -> std::borrow::Cow<'_, str> {
    let key = canonical_process_key_ref(name);
    if key.bytes().any(|b| b.is_ascii_uppercase()) {
        std::borrow::Cow::Owned(key.to_ascii_lowercase())
    } else {
        std::borrow::Cow::Borrowed(key)
    }
}

/// Check whether a process name appears in a persisted app list without
/// allocating. Semantics are identical to comparing
/// [`canonical_process_key`] for both sides: both the lookup name and every
/// list entry are canonicalised (trimmed, quotes stripped, basename only,
/// case-insensitive, one trailing `.exe` removed), so `foo`, `foo.exe`,
/// `FOO.EXE` and `C:\...\foo.exe` all match each other.
fn process_list_contains(list: &[String], process_name: &str) -> bool {
    let wanted = canonical_process_key_ref(process_name);
    list.iter()
        .any(|entry| canonical_process_key_ref(entry).eq_ignore_ascii_case(wanted))
}

/// Borrowing form of [`canonical_process_key`] for allocation-free matching.
/// The returned slice is the trimmed basename with one trailing `.exe`
/// stripped (in any ASCII case), still in its original case.
pub(crate) fn canonical_process_key_ref(name: &str) -> &str {
    let trimmed = name.trim().trim_matches('"');
    let base = trimmed.rsplit(['\\', '/']).next().unwrap_or(trimmed);
    const EXE_SUFFIX: &str = ".exe";
    let suffix_start = base.len().saturating_sub(EXE_SUFFIX.len());
    if base.len() >= EXE_SUFFIX.len() && base.is_char_boundary(suffix_start) {
        let (stem, suffix) = base.split_at(suffix_start);
        if suffix.eq_ignore_ascii_case(EXE_SUFFIX) {
            return stem;
        }
    }
    base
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
/// least one modifier is required, except for bare F1-F11 and F13-F24
/// function keys (`F12` is Windows-reserved when unmodified or only shifted).
///
/// Parsing is case-insensitive, tolerates spaces around `+`, and rejects
/// malformed input: empty tokens (`Ctrl++S`, a trailing `+`), two keys, unknown
/// names, leading-zero function keys (`f01`), and Windows-reserved chords: the
/// `Ctrl+Alt+Del` secure-attention chord and `F12` without Ctrl, Alt or Win
/// (bare `F12` / `Shift+F12`; `Ctrl/Alt/Win+F12` are valid).
/// [`ParsedHotkey::to_accelerator`] returns the canonical spelling
/// (`Ctrl+Alt+Shift+Win` order, canonical key names such as
/// `Delete`/`PageUp`), which `sanitize` stores.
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
        // A well-formed accelerator has one non-empty token per `+`-separated
        // component. Reject empty tokens (`Ctrl++S`, `Ctrl+Alt+S+`) instead of
        // silently skipping them.
        if part.is_empty() {
            return None;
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
    // Windows reserves Ctrl+Alt+Del as the secure attention sequence and
    // `RegisterHotKey` cannot register it; reject it here so the platform
    // reports an invalid accelerator instead of a registration failure.
    if ctrl && alt && !shift && !win && vk == 0x2E {
        return None;
    }
    // F12 is reserved by Windows for the debugger. `RegisterHotKey` fails for
    // F12 unless Ctrl, Alt or Win is also held (Shift+F12 is reserved too);
    // reject bare `F12` / `Shift+F12` here so the platform reports an invalid
    // accelerator instead of a registration failure, while
    // `Ctrl/Alt/Win+F12` and `F1-F11`/`F13-F24` keep working.
    if vk == 0x7B && !ctrl && !alt && !win {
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
        // Canonical F1..F24 only: reject leading zeros (`f01`) and empty or
        // non-numeric suffixes.
        if !rest.is_empty() && !rest.starts_with('0') {
            if let Ok(n) = rest.parse::<u32>() {
                if (1..=24).contains(&n) {
                    return Some(0x70 + (n - 1));
                }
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
mod tests;
