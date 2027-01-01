//! Monitor enumeration and per-monitor cached metadata (device name, friendly
//! name, geometry, refresh rate, DPI).

use super::{bump_display_cache_generation, display_cache_generation, fill_generation_current};
use crate::util::{from_wide, init_dpi_awareness, lock, wide};
use crate::MonitorInfo;
use std::{collections::HashMap, mem::size_of, sync::Mutex};
use windows::core::{BOOL, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayDevicesW, EnumDisplayMonitors, EnumDisplaySettingsW, GetDC, GetDeviceCaps,
    GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, ReleaseDC, DEVMODEW, DISPLAY_DEVICEW,
    DISPLAY_DEVICE_ACTIVE, ENUM_CURRENT_SETTINGS, HDC, HMONITOR, LOGPIXELSX, MONITORINFO,
    MONITORINFOEXW, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::MONITORINFOF_PRIMARY;

const MONITOR_CACHE_TTL_MS: u64 = 3000;
type MonitorCacheMap = HashMap<isize, (MonitorInfo, bool)>;
type MonitorCache = Option<(u64, MonitorCacheMap)>;
/// Cached monitor info plus whether it was built by a full-resolution caller
/// (friendly device description, refresh rate and DPI filled in). The hook path
/// only needs identity/geometry and accepts a core entry.
static MONITOR_CACHE: Mutex<MonitorCache> = Mutex::new(None);
/// Small TTL cache for [`primary_refresh_hz`]: `(built_at_ms, hz)`. The
/// primary-monitor refresh rate is polled every 2 s by the runtime's display
/// check; without this cache each poll ran the full `list_monitors`
/// enumeration (display-device descriptions + DPI). Cleared together with
/// `MONITOR_CACHE` by [`invalidate_monitor_cache`] on display changes/unlock/
/// resume so the restarted pacer reads the new mode immediately.
static PRIMARY_REFRESH_CACHE: Mutex<Option<(u64, u32)>> = Mutex::new(None);

/// Drop cached monitor metadata and the cached primary refresh rate so the
/// next query re-enumerates the current display topology/mode/DPI.
///
/// Call on `WM_DISPLAYCHANGE` / session unlock / system resume (before
/// restarting the pacer) and anywhere a stale 3 s cache entry would be wrong.
/// Also drops the hook-path target caches ([`super::window_process`]), which
/// embed monitor identity/height, so the next wheel event re-resolves against
/// the new topology instead of serving an 800 ms stale target, and advances the
/// shared display-cache generation.
///
/// The caches are cleared and the generation advanced while **all** cache locks
/// are held: a reader always observes either `(pre-change entry, old
/// generation)` or `(empty cache, new generation)`, and an in-flight fill that
/// captured the old generation is rejected when it tries to publish (so it can
/// neither resurrect stale data nor overwrite a fresher entry).
pub fn invalidate_monitor_cache() {
    // Lock order (also used by no reader in reverse): monitor -> primary ->
    // target -> uwp. No code path takes a later lock and then an earlier one.
    let mut monitor = lock(&MONITOR_CACHE);
    let mut primary = lock(&PRIMARY_REFRESH_CACHE);
    let mut target = super::window_process::lock_target_caches();
    *monitor = None;
    *primary = None;
    bump_display_cache_generation();
    target.clear();
}

// ---------------------------------------------------------------------------
// Monitor enumeration
// ---------------------------------------------------------------------------

fn display_device_string(device_name: &str) -> Option<String> {
    let wname = wide(device_name);
    // Prefer the active monitor description; retry without the flag if needed.
    for flags in [DISPLAY_DEVICE_ACTIVE.0, 0u32] {
        let mut dd = DISPLAY_DEVICEW {
            cb: size_of::<DISPLAY_DEVICEW>() as u32,
            ..Default::default()
        };
        // SAFETY: valid device-name string and sized DISPLAY_DEVICEW out struct.
        let ok =
            unsafe { EnumDisplayDevicesW(PCWSTR(wname.as_ptr()), 0, &mut dd, flags) }.as_bool();
        if ok {
            let s = from_wide(&dd.DeviceString);
            if !s.trim().is_empty() {
                return Some(s.trim().to_owned());
            }
        }
    }
    None
}

/// Cheap "Display N" fallback name derived from `\\.\DISPLAYn` without any
/// display-driver query (used by the hook path when a full entry is not cached).
/// `index` is evaluated lazily only for unnamed/virtual displays whose device
/// name carries no trailing display number, so normal monitors never pay for
/// an enumeration-index lookup.
fn fallback_monitor_name(device_name: &str, index: impl FnOnce() -> usize) -> String {
    // "Display N" fallback: prefer the trailing number of `\\.\DISPLAYn`.
    let digits: String = device_name
        .chars()
        .rev()
        .take_while(|c| c.is_ascii_digit())
        .collect::<String>()
        .chars()
        .rev()
        .collect();
    if let Ok(n) = digits.parse::<u32>() {
        if n >= 1 {
            return format!("Display {n}");
        }
    }
    format!("Display {}", index() + 1)
}

fn friendly_monitor_name(device_name: &str, index: impl FnOnce() -> usize) -> String {
    if let Some(name) = display_device_string(device_name) {
        return name;
    }
    fallback_monitor_name(device_name, index)
}

/// Find the real `EnumDisplayMonitors` enumeration index of `target` so the
/// "Display N" fallback for unnamed/virtual displays is distinct per monitor
/// (rather than always `Display 1`). Returns 0 when `target` is not found.
fn monitor_enum_index(target: HMONITOR) -> usize {
    struct IndexSearch {
        target: HMONITOR,
        next: usize,
        found: Option<usize>,
    }
    unsafe extern "system" fn enum_index_proc(
        hmon: HMONITOR,
        _hdc: HDC,
        _clip: *mut RECT,
        lparam: LPARAM,
    ) -> BOOL {
        crate::util::guard_ffi(BOOL(1), || unsafe {
            // SAFETY: `lparam` is the `&mut IndexSearch` from
            // `monitor_enum_index`, which outlives the enumeration.
            let state = &mut *(lparam.0 as *mut IndexSearch);
            if state.found.is_some() {
                return BOOL(0);
            }
            if hmon.0 == state.target.0 {
                state.found = Some(state.next);
                return BOOL(0);
            }
            state.next += 1;
            BOOL(1)
        })
    }
    let mut state = IndexSearch {
        target,
        next: 0,
        found: None,
    };
    // SAFETY: callback writes only into `state`, which outlives the call.
    let _ = unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(enum_index_proc),
            LPARAM(&mut state as *mut IndexSearch as isize),
        )
    };
    state.found.unwrap_or(0)
}

fn refresh_hz_for_device(device_name: &str) -> u32 {
    let wname = wide(device_name);
    let mut dm = DEVMODEW {
        dmSize: size_of::<DEVMODEW>() as u16,
        ..Default::default()
    };
    // SAFETY: valid device name and a sized DEVMODEW out struct.
    let ok =
        unsafe { EnumDisplaySettingsW(PCWSTR(wname.as_ptr()), ENUM_CURRENT_SETTINGS, &mut dm) }
            .as_bool();
    if ok {
        let hz = dm.dmDisplayFrequency;
        if hz > 1 {
            return hz;
        }
    }
    60
}

fn dpi_for_hm(hmon: HMONITOR) -> u32 {
    let mut dx = 0u32;
    let mut dy = 0u32;
    // SAFETY: valid HMONITOR and two out-pointers.
    if unsafe { GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dx, &mut dy) }.is_ok() && dx > 0 {
        return dx;
    }
    // Fallback for systems without Shcore: screen DC DPI (system DPI only).
    // SAFETY: GetDC(NULL) returns the screen DC; released on the same path.
    unsafe {
        let hdc = GetDC(None);
        if hdc.0.is_null() {
            return 96;
        }
        let dpi = GetDeviceCaps(Some(hdc), LOGPIXELSX);
        let _ = ReleaseDC(None, hdc);
        if dpi > 0 {
            dpi as u32
        } else {
            96
        }
    }
}

fn monitor_info_from_hm(hmon: HMONITOR, index: Option<usize>, full: bool) -> Option<MonitorInfo> {
    let mut mi = MONITORINFOEXW::default();
    mi.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: `mi` is a correctly sized MONITORINFOEXW passed as MONITORINFO.
    if !unsafe { GetMonitorInfoW(hmon, &mut mi.monitorInfo as *mut MONITORINFO) }.as_bool() {
        return None;
    }
    let info = mi.monitorInfo;
    let device_name = from_wide(&mi.szDevice);
    // The hook path only needs monitor identity/geometry (`AppTarget` carries
    // device name, friendly name and height): `EnumDisplayDevicesW`,
    // `EnumDisplaySettingsW` and `GetDpiForMonitor` are deferred to full
    // callers (`list_monitors`, `foreground_app`, `cursor_refresh_hz`).
    let index_of = || index.unwrap_or_else(|| monitor_enum_index(hmon));
    let friendly_name = if full {
        friendly_monitor_name(&device_name, index_of)
    } else {
        fallback_monitor_name(&device_name, index_of)
    };
    let refresh_hz = if full {
        refresh_hz_for_device(&device_name)
    } else {
        0
    };
    let dpi = if full { dpi_for_hm(hmon) } else { 0 };
    Some(MonitorInfo {
        friendly_name,
        refresh_hz,
        dpi,
        x: info.rcMonitor.left,
        y: info.rcMonitor.top,
        width_px: (info.rcMonitor.right - info.rcMonitor.left).max(0),
        height_px: (info.rcMonitor.bottom - info.rcMonitor.top).max(0),
        work_x: info.rcWork.left,
        work_y: info.rcWork.top,
        work_width_px: (info.rcWork.right - info.rcWork.left).max(0),
        work_height_px: (info.rcWork.bottom - info.rcWork.top).max(0),
        is_primary: (info.dwFlags & MONITORINFOF_PRIMARY) != 0,
        device_name,
    })
}

/// Publish `m` into the monitor cache for `key`.
///
/// Returns `true` when the entry was published and `false` when an
/// invalidation raced the fill (`fill_generation != current_generation`): in
/// that case the cache is left untouched — no pre-change entry is restored and
/// no fresher (possibly full-resolution) entry is overwritten — and the caller
/// retries against the new topology (or returns the value uncached).
///
/// A core-only fill (`full == false`) never downgrades a fresh
/// full-resolution entry for the same monitor: the hook path and a full caller
/// can resolve the same monitor concurrently, and the upgraded entry (friendly
/// name, refresh rate, DPI) must survive the hook fill. Only a full fill may
/// replace a core entry.
///
/// `now` is the time the fill started; a map older than [`MONITOR_CACHE_TTL_MS`]
/// is replaced first so stale keys cannot survive across TTL expiry.
fn publish_monitor_entry(
    cache: &mut MonitorCache,
    key: isize,
    m: &MonitorInfo,
    full: bool,
    now: u64,
    fill_generation: u64,
    current_generation: u64,
) -> bool {
    if !fill_generation_current(fill_generation, current_generation) {
        return false;
    }
    let stale = match cache.as_ref() {
        Some((at, _)) => now.saturating_sub(*at) >= MONITOR_CACHE_TTL_MS,
        None => true,
    };
    if stale {
        *cache = Some((now, HashMap::new()));
    }
    if let Some((_, map)) = cache.as_mut() {
        let keep_full = !full && map.get(&key).is_some_and(|(_, entry_full)| *entry_full);
        if !keep_full {
            map.insert(key, (m.clone(), full));
        }
    }
    true
}

pub(super) fn monitor_for_hm(hmon: HMONITOR, full: bool) -> Option<MonitorInfo> {
    if hmon.0.is_null() {
        return None;
    }
    let key = hmon.0 as isize;
    let now = crate::monotonic_ms();
    // Read a cache hit together with the generation, both under the cache
    // lock the invalidator takes (so a pre-change entry can never be paired
    // with the post-invalidation generation). `hit_generation` is `None` when
    // there was no hit; otherwise the generation observed with the entry.
    let hit: Option<(MonitorInfo, u64)> = {
        let guard = lock(&MONITOR_CACHE);
        let generation = display_cache_generation();
        guard
            .as_ref()
            .filter(|(at, _)| now.saturating_sub(*at) < MONITOR_CACHE_TTL_MS)
            .and_then(|(_, map)| {
                map.get(&key).and_then(|(m, entry_full)| {
                    if !full || *entry_full {
                        Some((m.clone(), generation))
                    } else {
                        None
                    }
                })
            })
    };
    if let Some((m, hit_generation)) = hit {
        if fill_generation_current(hit_generation, display_cache_generation()) {
            return Some(m);
        }
    }
    // Compute outside the lock, but remember the generation the display state
    // was read under. If an invalidation (display change / unlock / resume)
    // lands while we are reading, the computed value may be pre-change: it is
    // never published; retry once against the new topology instead.
    let mut last = None;
    for attempt in 0..2 {
        let fill_generation = display_cache_generation();
        let now = if attempt == 0 {
            now
        } else {
            crate::monotonic_ms()
        };
        let m = monitor_info_from_hm(hmon, None, full)?;
        let mut guard = lock(&MONITOR_CACHE);
        if publish_monitor_entry(
            &mut guard,
            key,
            &m,
            full,
            now,
            fill_generation,
            display_cache_generation(),
        ) {
            return Some(m);
        }
        last = Some(m);
    }
    // The topology kept changing under us (or `hmon` went stale): hand back
    // the last value without caching it so the next call re-resolves.
    last
}

pub(super) fn monitor_for_point(x: i32, y: i32, full: bool) -> Option<MonitorInfo> {
    // SAFETY: plain coordinate query.
    let hmon = unsafe { MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST) };
    monitor_for_hm(hmon, full)
}

pub(super) fn monitor_for_window(hwnd: HWND, full: bool) -> Option<MonitorInfo> {
    // SAFETY: plain window-handle query.
    let hmon = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    monitor_for_hm(hmon, full)
}

struct MonitorEnumState {
    list: Vec<(HMONITOR, MONITORINFOEXW)>,
}

unsafe extern "system" fn enum_monitor_proc(
    hmon: HMONITOR,
    _hdc: HDC,
    _clip: *mut RECT,
    lparam: LPARAM,
) -> BOOL {
    // A panic inside the callback body must never unwind across the FFI
    // boundary; treat it as "skip this monitor and keep enumerating".
    crate::util::guard_ffi(BOOL(1), || unsafe {
        // SAFETY: `lparam` is the `&mut MonitorEnumState` from `list_monitors`.
        let state = &mut *(lparam.0 as *mut MonitorEnumState);
        let mut mi = MONITORINFOEXW::default();
        mi.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        // SAFETY: sized MONITORINFOEXW out struct.
        if GetMonitorInfoW(hmon, &mut mi.monitorInfo as *mut MONITORINFO).as_bool() {
            state.list.push((hmon, mi));
        }
        BOOL(1)
    })
}

/// Enumerate monitors in physical pixels (process becomes per-monitor DPI aware
/// on first use). Refresh rate falls back to 60 when unknown; DPI falls back to
/// the screen DC / 96.
pub fn list_monitors() -> Vec<MonitorInfo> {
    init_dpi_awareness();
    let mut state = MonitorEnumState { list: Vec::new() };
    // SAFETY: callback writes into `state`, which outlives the call.
    let _ = unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(enum_monitor_proc),
            LPARAM(&mut state as *mut MonitorEnumState as isize),
        )
    };
    state
        .list
        .iter()
        .enumerate()
        .map(|(idx, (hmon, mi))| {
            let info = mi.monitorInfo;
            let device_name = from_wide(&mi.szDevice);
            let friendly_name = friendly_monitor_name(&device_name, || idx);
            let refresh_hz = refresh_hz_for_device(&device_name);
            let dpi = dpi_for_hm(*hmon);
            MonitorInfo {
                friendly_name,
                refresh_hz,
                dpi,
                x: info.rcMonitor.left,
                y: info.rcMonitor.top,
                width_px: (info.rcMonitor.right - info.rcMonitor.left).max(0),
                height_px: (info.rcMonitor.bottom - info.rcMonitor.top).max(0),
                work_x: info.rcWork.left,
                work_y: info.rcWork.top,
                work_width_px: (info.rcWork.right - info.rcWork.left).max(0),
                work_height_px: (info.rcWork.bottom - info.rcWork.top).max(0),
                is_primary: (info.dwFlags & MONITORINFOF_PRIMARY) != 0,
                device_name,
            }
        })
        .collect()
}

/// Cheap primary-monitor refresh-rate query: one `EnumDisplayMonitors` pass
/// with `GetMonitorInfoW` only (no display-device description and no DPI
/// query, unlike [`list_monitors`]), then `EnumDisplaySettingsW` for the
/// primary device (first enumerated device when no primary flag is reported).
fn query_primary_refresh_hz() -> u32 {
    struct RefreshState {
        primary_device: Option<String>,
        any_device: Option<String>,
    }

    unsafe extern "system" fn refresh_monitor_proc(
        hmon: HMONITOR,
        _hdc: HDC,
        _clip: *mut RECT,
        lparam: LPARAM,
    ) -> BOOL {
        crate::util::guard_ffi(BOOL(1), || unsafe {
            // SAFETY: `lparam` is the `&mut RefreshState` from
            // `query_primary_refresh_hz`, which outlives the enumeration.
            let state = &mut *(lparam.0 as *mut RefreshState);
            let mut mi = MONITORINFOEXW::default();
            mi.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
            // SAFETY: sized MONITORINFOEXW out struct.
            if GetMonitorInfoW(hmon, &mut mi.monitorInfo as *mut MONITORINFO).as_bool() {
                let device = from_wide(&mi.szDevice);
                if !device.is_empty() {
                    let primary = (mi.monitorInfo.dwFlags & MONITORINFOF_PRIMARY) != 0;
                    if primary && state.primary_device.is_none() {
                        state.primary_device = Some(device);
                    } else if state.any_device.is_none() {
                        state.any_device = Some(device);
                    }
                }
            }
            BOOL(1)
        })
    }

    let mut state = RefreshState {
        primary_device: None,
        any_device: None,
    };
    // SAFETY: callback writes only into `state`, which outlives the call.
    let _ = unsafe {
        EnumDisplayMonitors(
            None,
            None,
            Some(refresh_monitor_proc),
            LPARAM(&mut state as *mut RefreshState as isize),
        )
    };
    match state.primary_device.or(state.any_device) {
        Some(device) => refresh_hz_for_device(&device),
        None => 60,
    }
}

/// Display refresh rate of the primary monitor (fallback 60).
///
/// Backed by a small TTL cache ([`PRIMARY_REFRESH_CACHE`], same 3 s TTL and
/// invalidation as the per-monitor cache) so the runtime's 2 s display check
/// does not run a full monitor enumeration on every poll; a display change
/// calls [`invalidate_monitor_cache`] first so the next call reads the new
/// mode immediately.
pub fn primary_refresh_hz() -> u32 {
    let now = crate::monotonic_ms();
    let hit = {
        let guard = lock(&PRIMARY_REFRESH_CACHE);
        let generation = display_cache_generation();
        match guard.as_ref() {
            Some((at, hz)) if now.saturating_sub(*at) < MONITOR_CACHE_TTL_MS && *hz > 1 => {
                Some((*hz, generation))
            }
            _ => None,
        }
    };
    if let Some((hz, hit_generation)) = hit {
        if fill_generation_current(hit_generation, display_cache_generation()) {
            return hz;
        }
    }
    let mut last = 0;
    for _ in 0..2 {
        let fill_generation = display_cache_generation();
        let hz = query_primary_refresh_hz();
        let mut guard = lock(&PRIMARY_REFRESH_CACHE);
        if fill_generation_current(fill_generation, display_cache_generation()) {
            *guard = Some((crate::monotonic_ms(), hz));
            return hz;
        }
        last = hz;
    }
    last
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primary_refresh_hz_is_sane_cached_and_invalidatable() {
        let _serial = super::super::cache_test_lock();
        invalidate_monitor_cache();
        let first = primary_refresh_hz();
        assert!(
            (2..=1000).contains(&first),
            "primary refresh must be a plausible rate, got {first}"
        );
        // A second call inside the TTL returns the cached value.
        assert_eq!(primary_refresh_hz(), first);
        // Invalidation forces a fresh query and still yields a sane rate.
        invalidate_monitor_cache();
        let second = primary_refresh_hz();
        assert!(
            (2..=1000).contains(&second),
            "primary refresh after invalidation must be plausible, got {second}"
        );
        // Per-monitor cache invalidation also works and re-enumerates cleanly.
        assert!(monitor_for_point(0, 0, true).is_some());
        invalidate_monitor_cache();
        let m = monitor_for_point(0, 0, true).expect("primary/nearest monitor must resolve");
        assert!(m.width_px >= 0 && m.height_px >= 0);
        assert!(m.refresh_hz > 1);
    }

    #[test]
    fn fallback_monitor_name_uses_enumeration_index_for_unnamed_displays() {
        // Named display: trailing number wins and the lazy index is not used.
        let name = fallback_monitor_name(r"\\.\DISPLAY7", || {
            panic!("index must not be evaluated for a numbered device name")
        });
        assert_eq!(name, "Display 7");
        // Unnamed / virtual display without a trailing number: real
        // enumeration index (zero-based) maps to "Display N+1".
        assert_eq!(fallback_monitor_name("", || 0), "Display 1");
        assert_eq!(fallback_monitor_name("VirtualMonitor", || 2), "Display 3");
    }

    fn monitor_fixture(name: &str, hz: u32, height_px: i32) -> MonitorInfo {
        MonitorInfo {
            device_name: r"\\.\DISPLAY1".to_owned(),
            friendly_name: name.to_owned(),
            x: 0,
            y: 0,
            width_px: 1920,
            height_px,
            work_x: 0,
            work_y: 0,
            work_width_px: 1920,
            work_height_px: height_px - 40,
            is_primary: true,
            refresh_hz: hz,
            dpi: 96,
        }
    }

    /// PS-8: a monitor fill computed while the display state was changing must
    /// never be published. `publish_monitor_entry` rejects a fill whose
    /// generation was superseded (leaving the cache untouched, so it neither
    /// restores pre-change data nor overwrites a fresher full entry), resets
    /// the map on TTL expiry, and keeps the core/full flag for matching
    /// generations.
    #[test]
    fn monitor_cache_fill_is_dropped_when_invalidation_races_it() {
        let _serial = super::super::cache_test_lock();
        let core = monitor_fixture("Display 1", 0, 1080);
        let full = monitor_fixture("Generic PnP Monitor", 160, 2160);
        let mut cache: MonitorCache = None;

        // Fill started at generation 5, but generation is now 6 (invalidation
        // landed while the old topology was being read): not published.
        assert!(!publish_monitor_entry(
            &mut cache, 0x10, &full, true, 1_000, 5, 6
        ));
        assert!(cache.is_none(), "rejected fill must not install a cache");

        // A fresh full entry installed at generation 6.
        assert!(publish_monitor_entry(
            &mut cache, 0x20, &full, true, 2_000, 6, 6
        ));
        // A stale core fill (captured at generation 5) must neither overwrite
        // nor downgrade the fresh full entry for the same key.
        assert!(!publish_monitor_entry(
            &mut cache, 0x20, &core, false, 2_100, 5, 6
        ));
        {
            let (at, map) = cache.as_ref().unwrap();
            assert_eq!(*at, 2_000);
            assert_eq!(map.len(), 1);
            let (entry, entry_full) = map.get(&0x20).unwrap();
            assert_eq!(entry.friendly_name, "Generic PnP Monitor");
            assert_eq!(entry.height_px, 2160);
            assert!(*entry_full, "fresh full entry must keep its full flag");
        }

        // Even with a *matching* generation a core-only fill must not downgrade
        // the fresh full entry for the same monitor (the hook path and a full
        // caller can resolve the same monitor concurrently).
        assert!(publish_monitor_entry(
            &mut cache, 0x20, &core, false, 2_200, 6, 6
        ));
        {
            let (at, map) = cache.as_ref().unwrap();
            assert_eq!(*at, 2_000);
            let (entry, entry_full) = map.get(&0x20).unwrap();
            assert_eq!(entry.friendly_name, "Generic PnP Monitor");
            assert_eq!(entry.height_px, 2160);
            assert!(
                *entry_full,
                "a core fill must not downgrade a full-resolution entry"
            );
        }

        // Matching generation publishes a core entry and keeps the flag.
        assert!(publish_monitor_entry(
            &mut cache, 0x10, &core, false, 2_500, 6, 6
        ));
        {
            let (_, map) = cache.as_ref().unwrap();
            assert_eq!(map.len(), 2);
            assert!(!map.get(&0x10).unwrap().1);
            assert_eq!(map.get(&0x10).unwrap().0.height_px, 1080);
            assert!(map.get(&0x20).unwrap().1);
        }

        // TTL expiry replaces the whole map before inserting the fresh entry,
        // so keys from the previous topology cannot survive.
        assert!(publish_monitor_entry(
            &mut cache, 0x30, &core, false, 6_000, 6, 6
        ));
        let (at, map) = cache.as_ref().unwrap();
        assert_eq!(*at, 6_000);
        assert_eq!(map.len(), 1);
        assert!(map.contains_key(&0x30));
    }
}
