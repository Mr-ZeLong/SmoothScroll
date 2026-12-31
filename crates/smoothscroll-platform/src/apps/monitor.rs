//! Monitor enumeration and per-monitor cached metadata (device name, friendly
//! name, geometry, refresh rate, DPI).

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
/// Cached monitor info plus whether it was built by a full-resolution caller
/// (friendly device description, refresh rate and DPI filled in). The hook path
/// only needs identity/geometry and accepts a core entry.
static MONITOR_CACHE: Mutex<Option<(u64, HashMap<isize, (MonitorInfo, bool)>)>> = Mutex::new(None);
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
pub fn invalidate_monitor_cache() {
    *lock(&MONITOR_CACHE) = None;
    *lock(&PRIMARY_REFRESH_CACHE) = None;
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
fn fallback_monitor_name(device_name: &str, index: usize) -> String {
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
    format!("Display {}", index + 1)
}

fn friendly_monitor_name(device_name: &str, index: usize) -> String {
    if let Some(name) = display_device_string(device_name) {
        return name;
    }
    fallback_monitor_name(device_name, index)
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

fn monitor_info_from_hm(hmon: HMONITOR, index: usize, full: bool) -> Option<MonitorInfo> {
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
    let friendly_name = if full {
        friendly_monitor_name(&device_name, index)
    } else {
        fallback_monitor_name(&device_name, index)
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

pub(super) fn monitor_for_hm(hmon: HMONITOR, full: bool) -> Option<MonitorInfo> {
    if hmon.0.is_null() {
        return None;
    }
    let key = hmon.0 as isize;
    let now = crate::monotonic_ms();
    {
        let guard = lock(&MONITOR_CACHE);
        if let Some((at, map)) = guard.as_ref() {
            if now.saturating_sub(*at) < MONITOR_CACHE_TTL_MS {
                if let Some((m, entry_full)) = map.get(&key) {
                    if !full || *entry_full {
                        return Some(m.clone());
                    }
                }
            }
        }
    }
    let m = monitor_info_from_hm(hmon, 0, full)?;
    let mut guard = lock(&MONITOR_CACHE);
    let stale = match guard.as_ref() {
        Some((at, _)) => now.saturating_sub(*at) >= MONITOR_CACHE_TTL_MS,
        None => true,
    };
    if stale {
        *guard = Some((now, HashMap::new()));
    }
    if let Some((_, map)) = guard.as_mut() {
        map.insert(key, (m.clone(), full));
    }
    Some(m)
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
        .filter_map(|(idx, (hmon, mi))| {
            let info = mi.monitorInfo;
            let device_name = from_wide(&mi.szDevice);
            let friendly_name = friendly_monitor_name(&device_name, idx);
            let refresh_hz = refresh_hz_for_device(&device_name);
            let dpi = dpi_for_hm(*hmon);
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
    {
        let guard = lock(&PRIMARY_REFRESH_CACHE);
        if let Some((at, hz)) = *guard {
            if now.saturating_sub(at) < MONITOR_CACHE_TTL_MS && hz > 1 {
                return hz;
            }
        }
    }
    let hz = query_primary_refresh_hz();
    *lock(&PRIMARY_REFRESH_CACHE) = Some((now, hz));
    hz
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn primary_refresh_hz_is_sane_cached_and_invalidatable() {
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
}
