//! Pure routing: decide whether a wheel event is smoothed or passed through
//! untouched, and resolve the effective profile/settings for it.
//!
//! The Windows layer gathers a small `RouteInput` (process name, monitor,
//! modifiers, elevated/UWP flags, device key) and calls [`resolve_route`].
//! Everything here is deterministic and unit-testable off-Windows.
//!
//! Hot-path cost: [`resolve_route`] keeps the direct scan path for small
//! configs (default settings: ~430 ns/event, zero allocations) and switches to
//! a cached [`RoutingIndex`] (canonical process sets + profile/binding maps)
//! when the routing surface is large. Callers that own a settings snapshot
//! can cache a [`RoutingIndex`] themselves and call [`resolve_route_indexed`]
//! to skip even the content fingerprint.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};

pub use crate::mode::{Axis, EffectiveConfig, EngineMode, InputSource, OutputPolicy};
use crate::settings::{
    canonical_process_key, canonical_process_key_cow, canonical_process_key_ref, AppSettings,
    QuickScrollModifier, RespectReduceMotion, ScrollProfile, ShiftWheelBehavior, WheelOutputMode,
    PROFILE_DISABLED,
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
        // The Windows key is never a quick-scroll modifier: Win+wheel chords
        // pass through untouched instead of being swallowed as quick scroll.
        if self.win {
            return false;
        }
        match modifier {
            QuickScrollModifier::None => false,
            QuickScrollModifier::Ctrl => self.ctrl && !self.alt && !self.shift,
            QuickScrollModifier::Alt => self.alt && !self.ctrl && !self.shift,
            QuickScrollModifier::Shift => self.shift && !self.ctrl && !self.alt,
            QuickScrollModifier::CtrlAlt => self.ctrl && self.alt && !self.shift,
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
#[derive(Clone, Debug, PartialEq)]
pub struct RouteDecision {
    pub capture: bool,
    pub pass: Option<PassReason>,
    pub axis: Axis,
    /// Signed input delta handed to the engine (direction already resolved and
    /// touchpad pixel multiplier applied). Magnitude remains in wheel units.
    pub delta: f64,
    pub source: InputSource,
    pub effective: EffectiveConfig,
    pub flags: RouteFlags,
}

impl RouteDecision {
    fn pass(mut effective: EffectiveConfig, reason: PassReason, input: &RouteInput<'_>) -> Self {
        // Populate basic fields so diagnostics can show what would have applied.
        effective.engine_mode = EngineMode::Legacy;
        effective.motion_mode = EngineMode::Legacy.motion_mode();
        effective.output = OutputPolicy::default();
        Self {
            capture: false,
            pass: Some(reason),
            axis: input.axis,
            delta: input.delta as f64,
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
    let wanted = canonical_process_key_cow(process_name);

    // 1. App + monitor binding. An unknown/deleted profile ID falls through to
    // the next precedence level instead of jumping straight to Global.
    // `sanitize()` canonicalises `process_name`; compare directly.
    if !wanted.is_empty() && !monitor_device_name.is_empty() {
        if let Some(binding) = settings.app_monitor_profiles.iter().find(|p| {
            p.process_name.as_str() == &*wanted
                && p.device_name.eq_ignore_ascii_case(monitor_device_name)
        }) {
            if let Some(choice) = choice_from_id(settings, &binding.profile_id) {
                return choice;
            }
        }
    }

    // 2. App binding (all monitors). Keys are canonical (`sanitize()`), so
    // this is a single map lookup; the fallback tolerates unsanitized legacy
    // keys without doing per-event work on the normal path.
    if !wanted.is_empty() {
        if let Some(value) = settings
            .app_profiles
            .get(&*wanted)
            .map(String::as_str)
            .or_else(|| {
                settings
                    .app_profiles
                    .iter()
                    .find(|(k, _)| canonical_process_key_ref(k).eq_ignore_ascii_case(&wanted))
                    .map(|(_, v)| v.as_str())
            })
        {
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

/// Profile choice for a force-enabled device: disabled bindings are skipped
/// instead of ending resolution, so the next matching precedence level (app
/// binding -> monitor binding -> global) supplies the profile. The disabled
/// sentinel still outranks lower levels for a normal (non-forced) device.
fn resolve_profile_choice_forced<'a>(
    settings: &'a AppSettings,
    process_name: &str,
    monitor_device_name: &str,
) -> ProfileChoice<'a> {
    let wanted = canonical_process_key_cow(process_name);

    // 1. App + monitor bindings: skip Disabled/unknown entries and use the
    // next matching binding/profile.
    if !wanted.is_empty() && !monitor_device_name.is_empty() {
        for binding in settings.app_monitor_profiles.iter().filter(|p| {
            p.process_name.as_str() == &*wanted
                && p.device_name.eq_ignore_ascii_case(monitor_device_name)
        }) {
            if let Some(ProfileChoice::Profile(profile)) =
                choice_from_id(settings, &binding.profile_id)
            {
                return ProfileChoice::Profile(profile);
            }
        }
    }

    // 2. App binding (single map entry): only a real profile applies.
    if !wanted.is_empty() {
        if let Some(value) = settings
            .app_profiles
            .get(&*wanted)
            .map(String::as_str)
            .or_else(|| {
                settings
                    .app_profiles
                    .iter()
                    .find(|(k, _)| canonical_process_key_ref(k).eq_ignore_ascii_case(&wanted))
                    .map(|(_, v)| v.as_str())
            })
        {
            if let Some(ProfileChoice::Profile(profile)) = choice_from_id(settings, value) {
                return ProfileChoice::Profile(profile);
            }
        }
    }

    // 3. Monitor bindings: skip Disabled/unknown entries.
    if !monitor_device_name.is_empty() {
        for binding in settings
            .monitor_profiles
            .iter()
            .filter(|m| m.device_name.eq_ignore_ascii_case(monitor_device_name))
        {
            if let Some(ProfileChoice::Profile(profile)) =
                choice_from_id(settings, &binding.profile_id)
            {
                return ProfileChoice::Profile(profile);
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
    // Trim hand-edited IDs the same way `sanitize` does. The disabled sentinel
    // is an assignment value, never a profile: `profile_by_id` rejects the
    // reserved ID, empty IDs and matches trimmed IDs (first profile wins for
    // duplicates, matching `sanitize`'s deterministic dedupe).
    let profile_id = profile_id.trim();
    if profile_id == PROFILE_DISABLED {
        Some(ProfileChoice::Disabled)
    } else {
        settings
            .profile_by_id(profile_id)
            .map(ProfileChoice::Profile)
    }
}

/// Minimum routing-surface size (list entries + profiles + bindings) above
/// which [`resolve_route`] uses the cached [`RoutingIndex`] instead of the
/// direct scan path. Small configs (default: 28 known games, no lists or
/// profiles) stay on the direct path and keep their existing cost; configs
/// with large/accumulated lists switch to O(1) lookups.
const ROUTING_INDEX_THRESHOLD: usize = 128;
/// Number of content-hash-keyed indices kept per thread by [`resolve_route`].
const ROUTING_INDEX_CACHE_ENTRIES: usize = 2;

thread_local! {
    /// Content-validated per-thread cache used by [`resolve_route`] for large
    /// routing surfaces.
    ///
    /// Entries are keyed by [`routing_surface_fingerprint`] (a 128-bit hash of
    /// exactly the settings fields [`RoutingIndex`] is built from), not by
    /// address or a revision counter: in-place edits to the lists, profiles,
    /// bindings or app-profile map change the fingerprint and rebuild the
    /// index, so the cache cannot serve stale routing data. A settings
    /// snapshot held by a caller (e.g. the runtime hook) can cache a
    /// [`RoutingIndex`] itself and call [`resolve_route_indexed`] to skip the
    /// fingerprint as well.
    static ROUTING_INDEX_CACHE: RefCell<Vec<(u128, RoutingIndex)>> = const { RefCell::new(Vec::new()) };
}

/// Precomputed lookup tables for [`resolve_route_indexed`].
///
/// Built once from an [`AppSettings`] snapshot:
/// * canonical-lowercase sets for the four process-name lists
///   (`game_mode_known_apps`, `excluded_apps`, `discrete_wheel_apps`,
///   `vertical_to_horizontal_apps`);
/// * profile ID -> index map (trimmed IDs, first profile wins, empty and
///   `__disabled__` IDs excluded — matching `profile_by_id`/`choice_from_id`);
/// * app-profile maps: raw-key exact lookup plus canonical-key alias lookup
///   (BTreeMap order, first canonical match wins), preserving the unsanitized
///   legacy-key fallback;
/// * app+monitor bindings grouped by exact binding `process_name`, keeping
///   list order (first matching device wins).
///
/// Monitor profiles and device profiles remain direct scans: they are tiny
/// and their first-match/case-insensitive order is preserved as-is. Profile
/// data is read from `settings` at lookup time; only IDs/bindings are indexed.
#[derive(Clone, Debug)]
pub struct RoutingIndex {
    games: HashSet<String>,
    excluded: HashSet<String>,
    discrete: HashSet<String>,
    vertical_to_horizontal: HashSet<String>,
    profiles: HashMap<String, usize>,
    app_profiles_exact: HashMap<String, String>,
    app_profiles_alias: HashMap<String, String>,
    app_monitor_profiles: HashMap<String, Vec<(String, String)>>,
}

impl RoutingIndex {
    /// Precompute the lookup tables for one settings snapshot.
    pub fn from_settings(settings: &AppSettings) -> Self {
        fn canonical_set(list: &[String]) -> HashSet<String> {
            let mut set = HashSet::with_capacity(list.len());
            for entry in list {
                // Lowercased canonical key; empty keys are kept so an empty
                // lookup behaves exactly like `process_list_contains`.
                set.insert(canonical_process_key(entry));
            }
            set
        }
        let mut profiles = HashMap::with_capacity(settings.profiles.len());
        for (i, profile) in settings.profiles.iter().enumerate() {
            let id = profile.id.trim();
            if id.is_empty() || id == PROFILE_DISABLED {
                continue;
            }
            profiles.entry(id.to_owned()).or_insert(i);
        }
        let mut app_profiles_exact = HashMap::with_capacity(settings.app_profiles.len());
        let mut app_profiles_alias = HashMap::with_capacity(settings.app_profiles.len());
        for (key, value) in &settings.app_profiles {
            // Exact lookup (the normal path: `wanted` is a canonical key and
            // `sanitize` stores canonical keys)...
            app_profiles_exact.insert(key.clone(), value.clone());
            // ...plus the unsanitized legacy-key fallback: first key in
            // BTreeMap order whose canonical form matches.
            let canonical = canonical_process_key(key);
            app_profiles_alias
                .entry(canonical)
                .or_insert_with(|| value.clone());
        }
        let mut app_monitor_profiles: HashMap<String, Vec<(String, String)>> = HashMap::new();
        for binding in &settings.app_monitor_profiles {
            app_monitor_profiles
                .entry(binding.process_name.clone())
                .or_default()
                .push((binding.device_name.clone(), binding.profile_id.clone()));
        }
        Self {
            games: canonical_set(&settings.game_mode_known_apps),
            excluded: canonical_set(&settings.excluded_apps),
            discrete: canonical_set(&settings.discrete_wheel_apps),
            vertical_to_horizontal: canonical_set(&settings.vertical_to_horizontal_apps),
            profiles,
            app_profiles_exact,
            app_profiles_alias,
            app_monitor_profiles,
        }
    }
}

/// Number of settings entries [`RoutingIndex`] has to canonicalise/index.
fn routing_surface_size(settings: &AppSettings) -> usize {
    settings.game_mode_known_apps.len()
        + settings.excluded_apps.len()
        + settings.discrete_wheel_apps.len()
        + settings.vertical_to_horizontal_apps.len()
        + settings.app_profiles.len()
        + settings.profiles.len()
        + settings.app_monitor_profiles.len()
}

/// 128-bit content fingerprint of exactly the settings fields
/// [`RoutingIndex`] is built from (two independent seeded 64-bit hashes).
///
/// Used only to validate the per-thread index cache in [`resolve_route`].
/// `0xff` separators and length prefixes make different list/map shapes hash
/// differently; `0xff` cannot occur in valid UTF-8, so strings cannot alias
/// across separators. Fallback/hit cost is O(surface bytes) hashing (no
/// canonicalisation, no allocation) versus O(surface) canonicalising scans;
/// callers holding a snapshot can bypass it with [`resolve_route_indexed`].
fn routing_surface_fingerprint(settings: &AppSettings) -> u128 {
    // Chunked (8 bytes/iteration) mixing keeps the validation pass cheap
    // relative to the canonicalising scans it replaces; two independent
    // accumulators form the 128-bit key. Lengths are fed explicitly and bytes
    // are packed little-endian, so different list/map shapes cannot alias.
    const MUL_A: u64 = 0x9e37_79b9_7f4a_7c15;
    const MUL_B: u64 = 0xbf58_476d_1ce4_e5b9;
    #[inline]
    fn mix_word(a: &mut u64, b: &mut u64, word: u64) {
        *a = (*a ^ word).wrapping_mul(MUL_A).rotate_left(29);
        *b = b
            .wrapping_add(word.rotate_left(23) ^ 0x5851_f42d_4c95_7f2d)
            .wrapping_mul(MUL_B)
            .rotate_left(31);
    }
    #[inline]
    fn feed(a: &mut u64, b: &mut u64, bytes: &[u8]) {
        let (chunks, tail) = bytes.as_chunks::<8>();
        for chunk in chunks {
            mix_word(a, b, u64::from_le_bytes(*chunk));
        }
        let mut word = tail.len() as u64;
        for (i, &byte) in tail.iter().enumerate() {
            word |= u64::from(byte) << (8 * (i + 1));
        }
        mix_word(a, b, word);
    }
    #[inline]
    fn feed_len(a: &mut u64, b: &mut u64, len: usize) {
        mix_word(a, b, len as u64);
    }
    let mut ha = 0xcbf2_9ce4_8422_2325;
    let mut hb = 0x6c62_272e_07bb_0142;
    for list in [
        &settings.game_mode_known_apps,
        &settings.excluded_apps,
        &settings.discrete_wheel_apps,
        &settings.vertical_to_horizontal_apps,
    ] {
        feed_len(&mut ha, &mut hb, list.len());
        for entry in list {
            feed_len(&mut ha, &mut hb, entry.len());
            feed(&mut ha, &mut hb, entry.as_bytes());
        }
    }
    feed_len(&mut ha, &mut hb, settings.profiles.len());
    for profile in &settings.profiles {
        feed_len(&mut ha, &mut hb, profile.id.len());
        feed(&mut ha, &mut hb, profile.id.as_bytes());
    }
    feed_len(&mut ha, &mut hb, settings.app_profiles.len());
    for (key, value) in &settings.app_profiles {
        feed_len(&mut ha, &mut hb, key.len());
        feed(&mut ha, &mut hb, key.as_bytes());
        feed_len(&mut ha, &mut hb, value.len());
        feed(&mut ha, &mut hb, value.as_bytes());
    }
    feed_len(&mut ha, &mut hb, settings.app_monitor_profiles.len());
    for binding in &settings.app_monitor_profiles {
        for field in [
            &binding.process_name,
            &binding.device_name,
            &binding.profile_id,
        ] {
            feed_len(&mut ha, &mut hb, field.len());
            feed(&mut ha, &mut hb, field.as_bytes());
        }
    }
    (u128::from(ha) << 64) | u128::from(hb)
}

/// Resolve the profile selected for `(process, monitor)` using a precomputed
/// [`RoutingIndex`]; semantics match [`resolve_profile_choice`] exactly.
pub fn resolve_profile_choice_indexed<'a>(
    settings: &'a AppSettings,
    index: &RoutingIndex,
    process_name: &str,
    monitor_device_name: &str,
) -> ProfileChoice<'a> {
    let wanted = canonical_process_key_cow(process_name);
    resolve_profile_choice_wanted(settings, index, &wanted, monitor_device_name)
}

/// Indexed profile choice for an already canonicalised `wanted` process key.
fn resolve_profile_choice_wanted<'a>(
    settings: &'a AppSettings,
    index: &RoutingIndex,
    wanted: &str,
    monitor_device_name: &str,
) -> ProfileChoice<'a> {
    // 1. App + monitor binding (exact binding process_name, first matching
    // device in list order; unknown/deleted profile falls through).
    if !wanted.is_empty() && !monitor_device_name.is_empty() {
        if let Some(bindings) = index.app_monitor_profiles.get(wanted) {
            if let Some((_, profile_id)) = bindings
                .iter()
                .find(|(device, _)| device.eq_ignore_ascii_case(monitor_device_name))
            {
                if let Some(choice) = choice_from_id_indexed(settings, index, profile_id) {
                    return choice;
                }
            }
        }
    }
    // 2. App binding: exact raw-key lookup first (matches `BTreeMap::get`
    // for the canonical `wanted`), then the legacy canonical-key alias.
    if !wanted.is_empty() {
        if let Some(value) = index
            .app_profiles_exact
            .get(wanted)
            .or_else(|| index.app_profiles_alias.get(wanted))
        {
            if let Some(choice) = choice_from_id_indexed(settings, index, value) {
                return choice;
            }
        }
    }
    // 3. Monitor binding (small list; first matching device).
    if !monitor_device_name.is_empty() {
        if let Some(binding) = settings
            .monitor_profiles
            .iter()
            .find(|m| m.device_name.eq_ignore_ascii_case(monitor_device_name))
        {
            match choice_from_id_indexed(settings, index, &binding.profile_id) {
                Some(ProfileChoice::Disabled) => return ProfileChoice::MonitorDisabled,
                Some(choice) => return choice,
                None => {}
            }
        }
    }
    ProfileChoice::Global
}

/// Indexed forced-enabled variant of [`resolve_profile_choice_wanted`]:
/// disabled/unknown bindings are skipped so resolution falls through to the
/// next matching precedence level.
fn resolve_profile_choice_forced_wanted<'a>(
    settings: &'a AppSettings,
    index: &RoutingIndex,
    wanted: &str,
    monitor_device_name: &str,
) -> ProfileChoice<'a> {
    if !wanted.is_empty() && !monitor_device_name.is_empty() {
        if let Some(bindings) = index.app_monitor_profiles.get(wanted) {
            for (_, profile_id) in bindings
                .iter()
                .filter(|(device, _)| device.eq_ignore_ascii_case(monitor_device_name))
            {
                if let Some(ProfileChoice::Profile(profile)) =
                    choice_from_id_indexed(settings, index, profile_id)
                {
                    return ProfileChoice::Profile(profile);
                }
            }
        }
    }
    if !wanted.is_empty() {
        if let Some(value) = index
            .app_profiles_exact
            .get(wanted)
            .or_else(|| index.app_profiles_alias.get(wanted))
        {
            if let Some(ProfileChoice::Profile(profile)) =
                choice_from_id_indexed(settings, index, value)
            {
                return ProfileChoice::Profile(profile);
            }
        }
    }
    if !monitor_device_name.is_empty() {
        for binding in settings
            .monitor_profiles
            .iter()
            .filter(|m| m.device_name.eq_ignore_ascii_case(monitor_device_name))
        {
            if let Some(ProfileChoice::Profile(profile)) =
                choice_from_id_indexed(settings, index, &binding.profile_id)
            {
                return ProfileChoice::Profile(profile);
            }
        }
    }
    ProfileChoice::Global
}

/// Indexed [`choice_from_id`]: trimmed ID, `__disabled__` sentinel, first
/// profile wins. Uses `Vec::get` so a mismatched settings/index pair can
/// never panic (unknown index -> `None` -> fall through).
fn choice_from_id_indexed<'a>(
    settings: &'a AppSettings,
    index: &RoutingIndex,
    profile_id: &str,
) -> Option<ProfileChoice<'a>> {
    let profile_id = profile_id.trim();
    if profile_id == PROFILE_DISABLED {
        Some(ProfileChoice::Disabled)
    } else {
        index
            .profiles
            .get(profile_id)
            .and_then(|&i| settings.profiles.get(i))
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
///
/// Fast path: when the routing surface is large (see
/// [`ROUTING_INDEX_THRESHOLD`]) the canonical sets and profile/binding maps
/// are built once into a [`RoutingIndex`] and cached per thread, keyed by a
/// 128-bit content fingerprint of exactly the settings fields the index
/// depends on (in-place settings edits invalidate it by content). Small
/// configs keep the original direct scan path. The decision is identical to
/// [`resolve_route_indexed`] with a freshly built index (unit-tested).
pub fn resolve_route(settings: &AppSettings, input: &RouteInput<'_>) -> RouteDecision {
    if routing_surface_size(settings) < ROUTING_INDEX_THRESHOLD {
        return resolve_route_impl(settings, None, input);
    }
    let fingerprint = routing_surface_fingerprint(settings);
    ROUTING_INDEX_CACHE.with(|cache| {
        let mut entries = cache.borrow_mut();
        if let Some(pos) = entries.iter().position(|(hash, _)| *hash == fingerprint) {
            return resolve_route_impl(settings, Some(&entries[pos].1), input);
        }
        let index = RoutingIndex::from_settings(settings);
        let decision = resolve_route_impl(settings, Some(&index), input);
        if entries.len() >= ROUTING_INDEX_CACHE_ENTRIES {
            entries.pop();
        }
        entries.insert(0, (fingerprint, index));
        decision
    })
}

/// Resolve routing using a precomputed [`RoutingIndex`] built from the same
/// `settings`.
///
/// Zero-scan hot path for callers that hold a settings snapshot: cache the
/// `RoutingIndex` alongside the snapshot (rebuild it when the snapshot is
/// replaced) and call this per event; no list scans, canonical-key
/// allocations or index hashing happen per event. The route decision is
/// identical to [`resolve_route`]. The index stores profile indices, so it
/// must be built from the same `settings` snapshot (a mismatched index cannot
/// panic; profile lookups simply fall through as unknown IDs).
pub fn resolve_route_indexed(
    settings: &AppSettings,
    index: &RoutingIndex,
    input: &RouteInput<'_>,
) -> RouteDecision {
    resolve_route_impl(settings, Some(index), input)
}

/// Shared routing implementation: `index = None` uses the original direct
/// scans (small configs), `Some` uses the precomputed lookup tables. Both
/// paths are kept in lock-step by `resolve_both` in the unit tests.
fn resolve_route_impl(
    settings: &AppSettings,
    index: Option<&RoutingIndex>,
    input: &RouteInput<'_>,
) -> RouteDecision {
    let mut effective = EffectiveConfig::base_from_settings(settings);
    let mut flags = RouteFlags::default();

    // Indexed lookups canonicalise the process name once; the direct path
    // keeps calling the settings helpers, which canonicalise per list.
    let wanted_cow = index.map(|_| canonical_process_key_cow(input.process_name));
    let wanted: &str = wanted_cow.as_deref().unwrap_or("");

    // `sanitize()` lowercases/trims device keys; match case-insensitively in
    // case routing is called before sanitisation.
    let device = input.device_key.and_then(|key| {
        let key = key.trim();
        settings
            .device_profiles
            .iter()
            .find(|d| d.device_key.eq_ignore_ascii_case(key))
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
    let is_game = match index {
        Some(index) => settings.game_mode_enabled && index.games.contains(wanted),
        None => settings.is_game(input.process_name),
    };
    if is_game {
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
    let is_excluded = match index {
        Some(index) => index.excluded.contains(wanted),
        None => settings.is_excluded(input.process_name),
    };
    if !device_forced && is_excluded {
        return RouteDecision::pass(effective, PassReason::AppExcluded, input);
    }

    // Resolve profile (app+monitor > app > monitor > global). A force-enabled
    // device skips disabled bindings and continues to the next matching
    // profile instead of dropping to Global.
    let profile_choice = match (index, device_forced) {
        (Some(index), false) => {
            resolve_profile_choice_wanted(settings, index, wanted, input.monitor_device_name)
        }
        (None, false) => {
            resolve_profile_choice(settings, input.process_name, input.monitor_device_name)
        }
        (Some(index), true) => {
            resolve_profile_choice_forced_wanted(settings, index, wanted, input.monitor_device_name)
        }
        (None, true) => {
            resolve_profile_choice_forced(settings, input.process_name, input.monitor_device_name)
        }
    };
    match profile_choice {
        ProfileChoice::Disabled if !device_forced => {
            return RouteDecision::pass(effective, PassReason::AppProfileDisabled, input);
        }
        ProfileChoice::MonitorDisabled if !device_forced => {
            return RouteDecision::pass(effective, PassReason::ProfileDisabled, input);
        }
        ProfileChoice::Profile(profile) => {
            effective.overlay_profile(profile);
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
    // Modifier handling and axis/direction resolution.
    let mods = input.modifiers;
    let quick = settings.quick_scroll_modifier;
    // Quick scroll is a plain-wheel speed modifier, so resolve it before the
    // Ctrl zoom / Alt / Ctrl+Alt passthrough branches; otherwise the Ctrl,
    // Alt and Ctrl+Alt quick-modifier options are unreachable when zoom or
    // passthrough is configured.
    let quick_active = input.axis == Axis::Vertical
        && quick != QuickScrollModifier::None
        && mods.matches_quick(quick);

    // Profile `vertical_to_horizontal` was overlaid by `overlay_profile`;
    // the global app list ORs on top of it. Conversion only applies to
    // physical vertical input: a physical horizontal (tilt) wheel must stay
    // horizontal and keep Raw passthrough. A quick-scroll chord is a plain
    // vertical gesture and is never converted to horizontal.
    let converts_vertical_to_horizontal = match index {
        Some(index) => index.vertical_to_horizontal.contains(wanted),
        None => settings.converts_vertical_to_horizontal(input.process_name),
    };
    let vertical_to_horizontal = !quick_active
        && input.axis == Axis::Vertical
        && (converts_vertical_to_horizontal || effective.vertical_to_horizontal);
    flags.vertical_to_horizontal = vertical_to_horizontal;

    let mut axis = input.axis;
    let mut sign: f64;
    let mut move_axis_to_horizontal = false;

    if input.axis == Axis::Vertical {
        // Ctrl+wheel: zoom (only when Ctrl is the isolated modifier).
        if !quick_active && mods.ctrl {
            if mods.alt || mods.shift || mods.win {
                return RouteDecision::pass(effective, PassReason::CtrlPassthrough, input);
            }
            if settings.modifier_passthrough.ctrl {
                return RouteDecision::pass(effective, PassReason::CtrlPassthrough, input);
            }
            let smooth_zoom = effective.smooth_zoom;
            // Use the overlaid effective output mode: a profile may override
            // the global Raw/SmoothPulses choice either way.
            if !smooth_zoom || effective.wheel_output_mode == WheelOutputMode::Raw {
                return RouteDecision::pass(effective, PassReason::ZoomDisabled, input);
            }
            let (zoom_invert, zoom_sensitivity) =
                (effective.zoom_invert, effective.zoom_sensitivity);
            flags.zoom = true;
            effective.speed_scale *= zoom_sensitivity.max(0.01);
            sign = if zoom_invert { -1.0 } else { 1.0 };
        } else if !quick_active && mods.alt && settings.modifier_passthrough.alt {
            return RouteDecision::pass(effective, PassReason::AltPassthrough, input);
        } else {
            // Plain vertical wheel (possibly Shift / Alt / quick modifier). A
            // quick-scroll chord falls through here so the configured quick
            // modifier is not stolen by zoom or passthrough, and stays a
            // plain vertical gesture: Shift+wheel quick scroll must not also
            // trigger Shift or vertical-to-horizontal conversion.
            if !quick_active
                && mods.shift
                && effective.shift_wheel_behavior == ShiftWheelBehavior::ConvertToHorizontal
            {
                flags.shift_converted = true;
                move_axis_to_horizontal = true;
            } else if !quick_active && vertical_to_horizontal {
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
        //
        // Ctrl is not zoom and Alt is not precision on this axis. Modifier
        // passthrough is a chord policy rather than an axis policy: with
        // `modifier_passthrough.ctrl`/`.alt` enabled the chord passes through
        // raw here just like on the vertical axis, instead of being captured
        // as smoothed horizontal scrolling. Without passthrough the modifier is
        // preserved around the smoothed horizontal event.
        if mods.ctrl && settings.modifier_passthrough.ctrl {
            return RouteDecision::pass(effective, PassReason::CtrlPassthrough, input);
        }
        if mods.alt && settings.modifier_passthrough.alt {
            return RouteDecision::pass(effective, PassReason::AltPassthrough, input);
        }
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

    // Touchpad requires the dedicated smoothing toggle. The pixel multiplier
    // is applied once to the routed `delta` at the end of this function; it is
    // deliberately not also folded into `speed_scale` (that squared the
    // multiplier for non-1.0 settings). `RouteDecision::delta` documents that
    // the multiplier is already included in the delta handed to the engine.
    if input.source == InputSource::Touchpad {
        flags.touchpad = true;
        if !settings.touchpad_smoothing_enabled {
            return RouteDecision::pass(effective, PassReason::TouchpadSmoothingOff, input);
        }
    }
    if input.source == InputSource::HighResWheel {
        flags.high_res = true;
    }

    // Quick scroll modifier and the fixed precision modifier (Alt).
    //
    // Both are keyed to the *vertical wheel gesture* (`input.axis`), not to
    // the output axis: an app/profile in `vertical_to_horizontal` (or a Shift
    // wheel conversion) still receives the user's vertical gesture, so
    // Alt-alone precision applies to the converted travel. Alt is "precision"
    // only when isolated: Ctrl+Alt is not precision (Ctrl passthrough/zoom
    // handles it), Alt+Shift is not precision (`!mods.shift`), and physical
    // horizontal Alt+wheel is a horizontal gesture, not precision.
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
    //
    // Raw passes plain events through, but not the deliberately re-targeted
    // ones: Ctrl+zoom is handled above (Raw + zoom passes as `ZoomDisabled`),
    // and Shift / vertical-to-horizontal conversion still captures (the user
    // configured conversion). Because V3 requires SmoothPulses output,
    // `EffectiveConfig::resolve` falls back to the Legacy 12-unit engine for
    // those captured Raw events: intended — Raw means "do not smooth plain
    // wheels", not "disable configured conversions".
    if effective.wheel_output_mode == WheelOutputMode::Raw
        && !flags.zoom
        && !flags.shift_converted
        && !vertical_to_horizontal
    {
        return RouteDecision::pass(effective, PassReason::RawOutputMode, input);
    }
    // Discrete-wheel apps force whole-notch compatibility output after the
    // zoom branch: Ctrl+zoom there is still captured as zoom, but the engine
    // emits only whole 120-unit steps (`quantum = 120`), so the
    // zoom-sensitivity-scaled target is rounded to whole notches (e.g. step
    // 144 × zoom 2 → 288 → 240). That quantisation is inherent to whole-notch
    // output ("only whole notches reach the app"), not a bug; it also applies
    // to touchpad events in those apps.
    let is_discrete_wheel_app = match index {
        Some(index) => index.discrete.contains(wanted),
        None => settings.is_discrete_wheel_app(input.process_name),
    };
    if is_discrete_wheel_app {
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
    let instant = !settings.animation_time_enabled || reduce_motion;

    // Collapse mode/V3/whole-notch/quantum/easing rules once. The engine
    // matches `effective.engine_mode` and reads `effective.output`; it never
    // re-normalises or clones the config per event.
    effective.resolve(settings, instant);

    // Effective delta handed to the engine: sign and touchpad pixel scaling
    // (the single place `touchpad_pixel_multiplier` is applied).
    let mut delta = input.delta as f64 * sign;
    if input.source == InputSource::Touchpad {
        delta *= settings.touchpad_pixel_multiplier.max(0.01);
    }

    RouteDecision {
        capture: true,
        pass: None,
        axis,
        delta,
        source: input.source,
        effective,
        flags,
    }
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
                ..Default::default()
            });
    }
}

#[cfg(test)]
mod tests;
