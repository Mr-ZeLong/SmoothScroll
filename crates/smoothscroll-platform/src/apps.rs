//! Monitor enumeration, window/process target resolution and running-app lists.
//!
//! Everything here is synchronous Win32. The hot path is
//! [`app_under_point`] (called from the low-level hook callback): it caches the
//! resolved window/process core for a short TTL and caches per-PID process
//! metadata (image path, display name, elevation) so a wheel event does not
//! re-run `QueryFullProcessImageNameW`/version queries or `EnumDisplaySettingsW`
//! every time. The hook path is deliberately lazy: version-resource display
//! names, top-level UWP `EnumWindows` scans and full monitor queries are only
//! performed by full-resolution callers (`foreground_app`, `app_from_hwnd`,
//! `app_under_cursor`, `list_running_apps`, `list_monitors`) and cached for the
//! hook path to reuse.

use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr;
use std::sync::{Arc, Mutex};

use windows::core::{BOOL, PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, HWND, LPARAM, POINT, RECT};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayDevicesW, EnumDisplayMonitors, EnumDisplaySettingsW, GetDC, GetDeviceCaps,
    GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, ReleaseDC, DEVMODEW, DISPLAY_DEVICEW,
    DISPLAY_DEVICE_ACTIVE, ENUM_CURRENT_SETTINGS, HDC, HMONITOR, LOGPIXELSX, MONITORINFO,
    MONITORINFOEXW, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::Security::{GetTokenInformation, TokenElevation, TOKEN_ELEVATION, TOKEN_QUERY};
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, OpenProcessToken, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, EnumWindows, GetAncestor, GetClassNameW, GetCursorPos, GetForegroundWindow,
    GetWindowRect, GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsWindow,
    IsWindowVisible, WindowFromPoint, GA_ROOT, MONITORINFOF_PRIMARY,
};

use crate::util::{
    contains_ascii_ignore_case, current_pid, from_wide, init_dpi_awareness, lock, wide,
};
use crate::{AppTarget, MonitorInfo, RunningApp};

// ---------------------------------------------------------------------------
// Caches
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct ProcessMeta {
    process_name: String,
    display_name: String,
    /// True when `display_name` came from the executable's version resource (or
    /// from a caller that explicitly asked for it). The hook path resolves
    /// lazily and leaves the default name until a full-resolution caller runs.
    display_resolved: bool,
    exe_path: Option<String>,
    elevated: bool,
    windows_app_path: bool,
    /// Process creation time (FILETIME ticks) captured when the entry was
    /// built; re-checked on lookups to detect PID reuse.
    creation_time: Option<u64>,
    /// monotonic_ms when the entry was built (fallback TTL when the creation
    /// time cannot be read, e.g. protected/SYSTEM processes).
    at_ms: u64,
}

const PROCESS_CACHE_LIMIT: usize = 512;
/// Fallback max age for a cached process identity when creation-time
/// validation is impossible (protected processes cannot be opened).
const PROCESS_CACHE_TTL_MS: u64 = 30_000;
/// Version-info blocks larger than this are ignored: version queries only run
/// on full-resolution paths, and a malformed/huge resource must not turn into a
/// multi-megabyte allocation.
const MAX_VERSION_INFO_BYTES: u32 = 1 << 20;
static PROCESS_CACHE: Mutex<Option<HashMap<u32, Arc<ProcessMeta>>>> = Mutex::new(None);

/// Lifecycle: short TTL so a reused HWND or a changing window title converges
/// quickly. The hook callback calls this before dispatching each physical event;
/// its path resolves lazily (`display_name` stays the default, top-level UWP
/// enumeration is skipped) and full-resolution callers upgrade the entry.
const CORE_CACHE_TTL_MS: u64 = 800;

#[derive(Clone)]
struct AppCore {
    hwnd: isize,
    pid: u32,
    process_name: String,
    display_name: String,
    title: String,
    exe_path: Option<String>,
    is_elevated: bool,
    is_windows_app: bool,
}

struct CachedCore {
    root: isize,
    at_ms: u64,
    core: AppCore,
    display_resolved: bool,
    /// True when UWP frame-host resolution was attempted/final for this entry.
    /// The hook path leaves it false until a full-resolution caller runs.
    uwp_resolved: bool,
}

static CORE_CACHE: Mutex<Option<CachedCore>> = Mutex::new(None);

const MONITOR_CACHE_TTL_MS: u64 = 3000;
/// Cached monitor info plus whether it was built by a full-resolution caller
/// (friendly device description, refresh rate and DPI filled in). The hook path
/// only needs identity/geometry and accepts a core entry.
static MONITOR_CACHE: Mutex<Option<(u64, HashMap<isize, (MonitorInfo, bool)>)>> = Mutex::new(None);

/// Frame-host -> hosted `CoreWindow` resolutions discovered by full-resolution
/// callers (`foreground_app`, `app_from_hwnd`, `list_running_apps`). The hook
/// path reuses a validated entry instead of running a top-level `EnumWindows`
/// scan; entries are re-validated with `IsWindow`, PID and title checks.
const UWP_CACHE_TTL_MS: u64 = 10_000;
const UWP_CACHE_LIMIT: usize = 8;

#[derive(Clone)]
struct UwpTarget {
    child_hwnd: isize,
    child_pid: u32,
    /// Frame-window title at the time the child was resolved ("" when empty).
    title: String,
    at_ms: u64,
}

static UWP_CACHE: Mutex<Option<HashMap<isize, UwpTarget>>> = Mutex::new(None);

// ---------------------------------------------------------------------------
// UTF-16 / window helpers
// ---------------------------------------------------------------------------

fn window_title(hwnd: HWND) -> String {
    if hwnd.0.is_null() {
        return String::new();
    }
    // SAFETY: `hwnd` is a window handle supplied by Win32; the buffer is owned.
    unsafe {
        let len = GetWindowTextLengthW(hwnd);
        let cap = if len > 0 {
            (len as usize).min(2048) + 1
        } else {
            512
        };
        let mut buf = vec![0u16; cap];
        let n = GetWindowTextW(hwnd, &mut buf).max(0) as usize;
        String::from_utf16_lossy(&buf[..n.min(buf.len())])
    }
}

fn class_name(hwnd: HWND) -> String {
    if hwnd.0.is_null() {
        return String::new();
    }
    let mut buf = [0u16; 256];
    // SAFETY: valid window handle, stack buffer with matching length.
    unsafe {
        let n = GetClassNameW(hwnd, &mut buf).max(0) as usize;
        from_wide(&buf[..n.min(buf.len())])
    }
}

fn window_pid(hwnd: HWND) -> u32 {
    let mut pid = 0u32;
    // SAFETY: valid handle (or null, which yields pid 0) and a live out-pointer.
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    pid
}

fn root_of(hwnd: HWND) -> HWND {
    // SAFETY: plain handle query; falls back to the input when there is no root.
    unsafe {
        let root = GetAncestor(hwnd, GA_ROOT);
        if root.0.is_null() {
            hwnd
        } else {
            root
        }
    }
}

// ---------------------------------------------------------------------------
// Process metadata (image path, display name, elevation)
// ---------------------------------------------------------------------------

fn file_name_lower(path: &str) -> Option<String> {
    let name = path.rsplit(['\\', '/']).next()?.trim();
    if name.is_empty() {
        None
    } else {
        Some(name.to_ascii_lowercase())
    }
}

fn default_display_name(process_name: &str) -> String {
    let stem = process_name.strip_suffix(".exe").unwrap_or(process_name);
    match stem {
        "applicationframehost" => "Application Frame Host".to_owned(),
        "systemsettings" => "Settings".to_owned(),
        "calculatorapp" | "calculator" => "Calculator".to_owned(),
        "microsoft.photos" | "photos" => "Photos".to_owned(),
        "winstore.app" | "windowsstore" | "microsoft.windowsstore" => "Microsoft Store".to_owned(),
        "notepad" | "microsoft.windowsnotepad" => "Notepad".to_owned(),
        _ => stem.to_owned(),
    }
}

fn query_image_path(pid: u32) -> Option<String> {
    // SAFETY: OpenProcess with limited-information rights; handle is closed on
    // every path; `buf`/`len` form a valid out buffer for QueryFullProcessImageNameW.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 1024];
        let mut len = buf.len() as u32;
        let res = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        );
        let _ = CloseHandle(handle);
        res.ok()?;
        let n = (len as usize).min(buf.len());
        if n == 0 {
            return None;
        }
        let s = String::from_utf16_lossy(&buf[..n]);
        if s.is_empty() {
            None
        } else {
            Some(s)
        }
    }
}

/// Toolhelp fallback: executable file name (no path) for `pid`.
fn toolhelp_process_name(pid: u32) -> Option<String> {
    // SAFETY: snapshot handle is closed on all paths; PROCESSENTRY32W is sized.
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?;
        let mut pe = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut found = None;
        if Process32FirstW(snap, &mut pe).is_ok() {
            loop {
                if pe.th32ProcessID == pid {
                    let name = from_wide(&pe.szExeFile);
                    if !name.is_empty() {
                        found = Some(name);
                    }
                    break;
                }
                if Process32NextW(snap, &mut pe).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
        found
    }
}

/// True when `pid` is elevated *or* its elevation could not be determined.
///
/// Failing open (unknown => elevated) is deliberate: `resolve_route` passes
/// elevated targets through, so an unqueryable target gets native scrolling
/// instead of being swallowed by the hook and then dropped by a UIPI-blocked
/// `SendInput`. Reporting `false` on failure used to turn such targets into
/// dead scrolls.
fn is_process_elevated(pid: u32) -> bool {
    // SAFETY: all handles are closed; token buffer is exactly TOKEN_ELEVATION
    // and the returned length is ignored beyond success/failure.
    unsafe {
        let Ok(proc) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return true;
        };
        let mut token = HANDLE(ptr::null_mut());
        if OpenProcessToken(proc, TOKEN_QUERY, &mut token).is_err() {
            let _ = CloseHandle(proc);
            return true;
        }
        let mut elev = TOKEN_ELEVATION { TokenIsElevated: 0 };
        let mut ret_len = 0u32;
        let ok = GetTokenInformation(
            token,
            TokenElevation,
            Some(&mut elev as *mut TOKEN_ELEVATION as *mut c_void),
            size_of::<TOKEN_ELEVATION>() as u32,
            &mut ret_len,
        )
        .is_ok();
        let _ = CloseHandle(token);
        let _ = CloseHandle(proc);
        if !ok {
            return true;
        }
        elev.TokenIsElevated != 0
    }
}

fn path_is_windows_app(path: &str) -> bool {
    contains_ascii_ignore_case(path, "\\windowsapps\\")
        || contains_ascii_ignore_case(path, "\\windowsapps")
}

/// Built-in Windows / Store app heuristics (these already have native smooth
/// scrolling, so the router passes them through unless force-enabled).
fn is_builtin_windows_app_name(process_name: &str) -> bool {
    let name = process_name.to_ascii_lowercase();
    matches!(
        name.as_str(),
        "applicationframehost.exe"
            | "systemsettings.exe"
            | "calculatorapp.exe"
            | "calculator.exe"
            | "microsoft.photos.exe"
            | "photos.exe"
            | "winstore.app.exe"
            | "windowsstore.exe"
            | "microsoft.windowsstore.exe"
            | "notepad.exe"
            | "microsoft.windowsnotepad.exe"
    ) || name.starts_with("microsoft.photos")
        || name.starts_with("microsoft.windowsstore")
        || name.starts_with("winstore.app")
        || name.starts_with("calculatorapp")
}

/// Extract `FileDescription` from the executable's version resource.
fn file_description(path: &str) -> Option<String> {
    // SAFETY: version APIs operate on a NUL-terminated path and a buffer whose
    // size is exactly what GetFileVersionInfoSizeW reported. Returned pointers
    // are only read while `buf` is alive and are read unaligned.
    unsafe {
        let wpath = wide(path);
        let size = GetFileVersionInfoSizeW(PCWSTR(wpath.as_ptr()), None);
        if size == 0 || size > MAX_VERSION_INFO_BYTES {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        GetFileVersionInfoW(
            PCWSTR(wpath.as_ptr()),
            None,
            size,
            buf.as_mut_ptr() as *mut c_void,
        )
        .ok()?;

        let mut lang = 0x0409u16;
        let mut codepage = 0x04b0u16;
        let trans_key = wide("\\VarFileInfo\\Translation");
        let mut ptr: *mut c_void = ptr::null_mut();
        let mut len = 0u32;
        if VerQueryValueW(
            buf.as_ptr() as *const c_void,
            PCWSTR(trans_key.as_ptr()),
            &mut ptr,
            &mut len,
        )
        .as_bool()
            && !ptr.is_null()
            && len >= 4
        {
            lang = ptr::read_unaligned(ptr as *const u16);
            codepage = ptr::read_unaligned((ptr as *const u16).add(1));
        }

        let mut candidates = vec![(lang, codepage)];
        if (lang, codepage) != (0x0409, 0x04b0) {
            candidates.push((0x0409, 0x04b0));
        }
        if (lang, codepage) != (0x0409, 0x04e4) {
            candidates.push((0x0409, 0x04e4));
        }

        for (l, cp) in candidates {
            let key = wide(&format!(
                "\\StringFileInfo\\{l:04x}{cp:04x}\\FileDescription"
            ));
            let mut val_ptr: *mut c_void = ptr::null_mut();
            let mut val_len = 0u32;
            if VerQueryValueW(
                buf.as_ptr() as *const c_void,
                PCWSTR(key.as_ptr()),
                &mut val_ptr,
                &mut val_len,
            )
            .as_bool()
                && !val_ptr.is_null()
                && val_len > 0
            {
                let mut chars: Vec<u16> = Vec::new();
                // `val_len` is in characters for string values; cap defensively
                // so a malformed block cannot make this loop read endlessly.
                let max = (val_len as usize).max(1).min(1024);
                for i in 0..max {
                    let c = ptr::read_unaligned((val_ptr as *const u16).add(i));
                    if c == 0 {
                        break;
                    }
                    chars.push(c);
                }
                let text = String::from_utf16_lossy(&chars);
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    return Some(trimmed.to_owned());
                }
            }
        }
        None
    }
}

/// Process creation time (FILETIME ticks) for PID-reuse detection. `None` when
/// the process cannot be opened (protected/SYSTEM) or has also exited; callers
/// then fall back to the cache TTL.
fn query_creation_time(pid: u32) -> Option<u64> {
    if pid == 0 {
        return None;
    }
    // SAFETY: handle is closed on every path; FILETIME out-pointers are valid.
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut creation = FILETIME::default();
        let mut exit = FILETIME::default();
        let mut kernel = FILETIME::default();
        let mut user = FILETIME::default();
        let ok = GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user).is_ok();
        let _ = CloseHandle(handle);
        if ok {
            Some(((creation.dwHighDateTime as u64) << 32) | creation.dwLowDateTime as u64)
        } else {
            None
        }
    }
}

/// Cached identity lookup with PID-reuse validation:
/// * entry has a creation time -> it must still be readable and equal; if the
///   process can no longer be opened (exited or permissions changed) the entry
///   is rebuilt so a reused PID cannot inherit stale metadata;
/// * entry has no creation time (protected/SYSTEM target that could never be
///   opened) -> entry must be younger than `PROCESS_CACHE_TTL_MS`.
///
/// A lazily-resolved entry (hook path) is upgraded in place when a
/// full-resolution caller asks for the version-resource display name.
fn process_meta_cache_lookup(
    pid: u32,
    resolve_display: bool,
    now: u64,
) -> Option<Arc<ProcessMeta>> {
    let cached = {
        let guard = lock(&PROCESS_CACHE);
        guard.as_ref()?.get(&pid)?.clone()
    };
    let identity_ok = match cached.creation_time {
        Some(cached_ct) => query_creation_time(pid) == Some(cached_ct),
        None => now.saturating_sub(cached.at_ms) < PROCESS_CACHE_TTL_MS,
    };
    if !identity_ok {
        return None;
    }
    if !resolve_display || cached.display_resolved {
        return Some(cached);
    }
    let display_name = cached
        .exe_path
        .as_deref()
        .and_then(file_description)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| cached.display_name.clone());
    let upgraded = Arc::new(ProcessMeta {
        display_name,
        display_resolved: true,
        at_ms: now,
        ..(*cached).clone()
    });
    let mut guard = lock(&PROCESS_CACHE);
    if let Some(map) = guard.as_mut() {
        map.insert(pid, upgraded.clone());
    }
    Some(upgraded)
}

/// Resolve process metadata for `pid`. `resolve_display` controls whether the
/// executable's version resource (`FileDescription`) is read: hook-path callers
/// pass `false` and keep the cheap default display name, while
/// foreground/UI callers pass `true`.
fn process_meta(pid: u32, resolve_display: bool) -> Option<Arc<ProcessMeta>> {
    if pid == 0 {
        return None;
    }
    let now = crate::monotonic_ms();
    if let Some(meta) = process_meta_cache_lookup(pid, resolve_display, now) {
        return Some(meta);
    }

    let creation_time = query_creation_time(pid);
    let exe_path = query_image_path(pid);
    let mut process_name = exe_path
        .as_deref()
        .and_then(file_name_lower)
        .unwrap_or_default();
    if process_name.is_empty() {
        if let Some(name) = toolhelp_process_name(pid) {
            process_name = name.to_ascii_lowercase();
        }
    }
    if process_name.is_empty() {
        return None;
    }

    let display_name = if resolve_display {
        exe_path
            .as_deref()
            .and_then(file_description)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| default_display_name(&process_name))
    } else {
        default_display_name(&process_name)
    };
    let elevated = is_process_elevated(pid);
    let windows_app_path = exe_path
        .as_deref()
        .map(path_is_windows_app)
        .unwrap_or(false);

    let meta = Arc::new(ProcessMeta {
        process_name,
        display_name,
        display_resolved: resolve_display,
        exe_path,
        elevated,
        windows_app_path,
        creation_time,
        at_ms: now,
    });

    let mut guard = lock(&PROCESS_CACHE);
    let map = guard.get_or_insert_with(HashMap::new);
    if map.len() >= PROCESS_CACHE_LIMIT {
        map.clear();
    }
    map.insert(pid, meta.clone());
    Some(meta)
}

// ---------------------------------------------------------------------------
// UWP frame-host resolution
// ---------------------------------------------------------------------------

struct CoreSearch {
    root_pid: u32,
    found: Option<(HWND, u32)>,
}

unsafe extern "system" fn enum_child_core_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` is the `&mut CoreSearch` passed by `find_core_window`,
    // which outlives the EnumChildWindows call.
    let search = unsafe { &mut *(lparam.0 as *mut CoreSearch) };
    if search.found.is_some() {
        return BOOL(0);
    }
    if class_name(hwnd).eq_ignore_ascii_case("Windows.UI.Core.CoreWindow") {
        let pid = window_pid(hwnd);
        if pid != 0 && pid != search.root_pid {
            search.found = Some((hwnd, pid));
            return BOOL(0);
        }
    }
    BOOL(1)
}

/// For an `ApplicationFrameHost.exe` frame window, find the hosted app's
/// `Windows.UI.Core.CoreWindow` child (owned by a different PID).
///
/// Windows 10 hosts the CoreWindow as a child of the frame window. On Windows
/// 11 (22H2+) the app's CoreWindow is instead a separate top-level window owned
/// by the app process (the same title, overlapping the frame); the frame's only
/// children are `ApplicationFrameTitleBarWindow`/`ApplicationFrameInputSinkWindow`.
fn find_core_window_child(root: HWND) -> Option<(HWND, u32)> {
    let mut search = CoreSearch {
        root_pid: window_pid(root),
        found: None,
    };
    // SAFETY: `root` is a valid window; callback writes only into `search`,
    // which lives for the whole enumeration.
    unsafe {
        let _ = EnumChildWindows(
            Some(root),
            Some(enum_child_core_proc),
            LPARAM(&mut search as *mut CoreSearch as isize),
        );
    }
    search.found
}

struct TopCoreSearch {
    root_pid: u32,
    title: String,
    root_rect: RECT,
    best: Option<(i64, HWND, u32)>,
}

fn rect_area(r: &RECT) -> i64 {
    ((r.right - r.left).max(0) as i64) * ((r.bottom - r.top).max(0) as i64)
}

fn rect_intersection_area(a: &RECT, b: &RECT) -> i64 {
    let left = a.left.max(b.left);
    let top = a.top.max(b.top);
    let right = a.right.min(b.right);
    let bottom = a.bottom.min(b.bottom);
    if right > left && bottom > top {
        (right - left) as i64 * (bottom - top) as i64
    } else {
        0
    }
}

unsafe extern "system" fn enum_top_core_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` is the `&mut TopCoreSearch` passed by `find_uwp_core_window`.
    let search = unsafe { &mut *(lparam.0 as *mut TopCoreSearch) };
    // SAFETY: plain window queries on handles supplied by EnumWindows.
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            return BOOL(1);
        }
    }
    if !class_name(hwnd).eq_ignore_ascii_case("Windows.UI.Core.CoreWindow") {
        return BOOL(1);
    }
    let pid = window_pid(hwnd);
    if pid == 0 || pid == search.root_pid {
        return BOOL(1);
    }
    let wtitle = window_title(hwnd);
    if wtitle.trim().is_empty() || !wtitle.trim().eq_ignore_ascii_case(search.title.trim()) {
        return BOOL(1);
    }
    let mut rect = RECT::default();
    // SAFETY: valid window handle and sized RECT out-parameter.
    let _ = unsafe { GetWindowRect(hwnd, &mut rect) };
    let root_area = rect_area(&search.root_rect).max(1);
    let overlap = rect_intersection_area(&rect, &search.root_rect);
    // Title match is required (safe against shell frames with odd rects); the
    // overlap ratio only picks the best among same-titled windows.
    let score = overlap * 1000 / root_area;
    if search.best.map(|(s, _, _)| score > s).unwrap_or(true) {
        search.best = Some((score, hwnd, pid));
    }
    BOOL(1)
}

/// Resolve a frame-host window to the hosted app's CoreWindow: child first
/// (Windows 10), then a top-level `Windows.UI.Core.CoreWindow` with the same
/// title owned by a different process (Windows 11).
fn find_uwp_core_window(root: HWND, root_pid: u32, title: &str) -> Option<(HWND, u32)> {
    if let Some(found) = find_core_window_child(root) {
        return Some(found);
    }
    if title.trim().is_empty() {
        return None;
    }
    let mut root_rect = RECT::default();
    // SAFETY: valid frame window handle and sized RECT out-parameter.
    let _ = unsafe { GetWindowRect(root, &mut root_rect) };
    let mut search = TopCoreSearch {
        root_pid,
        title: title.to_owned(),
        root_rect,
        best: None,
    };
    // SAFETY: callback writes only into `search`, which outlives the call.
    let _ = unsafe {
        EnumWindows(
            Some(enum_top_core_proc),
            LPARAM(&mut search as *mut TopCoreSearch as isize),
        )
    };
    search.best.map(|(_, hwnd, pid)| (hwnd, pid))
}

fn record_uwp_target(root_key: isize, title: &str, child: HWND, child_pid: u32, now: u64) {
    let mut guard = lock(&UWP_CACHE);
    let map = guard.get_or_insert_with(HashMap::new);
    if map.len() >= UWP_CACHE_LIMIT {
        map.retain(|_, entry| now.saturating_sub(entry.at_ms) < UWP_CACHE_TTL_MS);
        if map.len() >= UWP_CACHE_LIMIT {
            map.clear();
        }
    }
    map.insert(
        root_key,
        UwpTarget {
            child_hwnd: child.0 as isize,
            child_pid,
            title: title.trim().to_owned(),
            at_ms: now,
        },
    );
}

/// Reuse a previously resolved frame-host -> CoreWindow mapping without running
/// `EnumWindows`/`EnumChildWindows` on the hook thread. The mapping is accepted
/// only while the frame title still matches and the child window still belongs
/// to the recorded PID.
fn lookup_uwp_target(root_key: isize, title: &str, now: u64) -> Option<(HWND, u32)> {
    let entry = {
        let guard = lock(&UWP_CACHE);
        guard.as_ref()?.get(&root_key)?.clone()
    };
    if now.saturating_sub(entry.at_ms) >= UWP_CACHE_TTL_MS {
        return None;
    }
    let trimmed = title.trim();
    if !entry.title.is_empty() && !trimmed.eq_ignore_ascii_case(&entry.title) {
        return None;
    }
    let child = HWND(entry.child_hwnd as *mut c_void);
    // SAFETY: harmless handle queries; a stale handle simply fails the checks.
    if !unsafe { IsWindow(Some(child)) }.as_bool() {
        return None;
    }
    if window_pid(child) != entry.child_pid {
        return None;
    }
    Some((child, entry.child_pid))
}

// ---------------------------------------------------------------------------
// Core target resolution + cache
// ---------------------------------------------------------------------------

/// Resolve the core targeting metadata for `root`.
///
/// `need_display` and `allow_top_uwp` select the work performed on a cache miss:
/// * hook path (`app_under_point`): `(false, false)` — no version-resource I/O,
///   no top-level `EnumWindows` UWP scan; a cached UWP mapping or the cheap child
///   scan is still used when available.
/// * full path (`foreground_app`, `app_from_hwnd`, `list_running_apps`):
///   `(true, true)` — reads the executable's `FileDescription` and resolves the
///   hosted Win11 CoreWindow, upgrading the cached entry for later hook hits.
fn resolve_core(root: HWND, need_display: bool, allow_top_uwp: bool) -> Option<AppCore> {
    let root_key = root.0 as isize;
    let now = crate::monotonic_ms();
    if let Some(cached) = lock(&CORE_CACHE).as_ref() {
        if cached.root == root_key
            && now.saturating_sub(cached.at_ms) < CORE_CACHE_TTL_MS
            && (cached.display_resolved || !need_display)
            && (cached.uwp_resolved || !allow_top_uwp)
        {
            return Some(cached.core.clone());
        }
    }

    let root_class = class_name(root);
    let root_pid = window_pid(root);
    if root_pid == 0 {
        return None;
    }
    let mut meta = process_meta(root_pid, need_display)?;
    let mut target_hwnd = root;
    let mut target_pid = root_pid;
    let mut title = window_title(root);
    let root_is_frame = root_class.eq_ignore_ascii_case("ApplicationFrameWindow");
    let mut uwp_resolved = true;

    if root_is_frame || meta.process_name == "applicationframehost.exe" {
        let found = if allow_top_uwp {
            let found = find_uwp_core_window(root, root_pid, &title);
            if let Some((child, child_pid)) = found {
                record_uwp_target(root_key, &title, child, child_pid, now);
            }
            found
        } else {
            lookup_uwp_target(root_key, &title, now).or_else(|| {
                let found = find_core_window_child(root);
                if let Some((child, child_pid)) = found {
                    record_uwp_target(root_key, &title, child, child_pid, now);
                }
                found
            })
        };
        match found {
            Some((child, child_pid)) => {
                if let Some(child_meta) = process_meta(child_pid, need_display) {
                    target_hwnd = child;
                    target_pid = child_pid;
                    meta = child_meta;
                    if title.trim().is_empty() {
                        title = window_title(child);
                    }
                } else {
                    // Child resolved but metadata unreadable: let a full caller
                    // retry; the hook path keeps the frame host (already flagged
                    // as a Windows app) and does not loop on the scan.
                    uwp_resolved = allow_top_uwp;
                }
            }
            None => {
                // Full callers attempted the top-level scan; the hook path used
                // only the cache + child scan, so a later full caller retries.
                uwp_resolved = allow_top_uwp;
            }
        }
    }
    if title.trim().is_empty() {
        title = window_title(target_hwnd);
    }
    let title = title.trim().to_owned();

    let is_windows_app = meta.windows_app_path
        || is_builtin_windows_app_name(&meta.process_name)
        || root_is_frame
        || root_class.eq_ignore_ascii_case("Windows.UI.Core.CoreWindow");

    let core = AppCore {
        hwnd: target_hwnd.0 as isize,
        pid: target_pid,
        process_name: meta.process_name.clone(),
        display_name: meta.display_name.clone(),
        title,
        exe_path: meta.exe_path.clone(),
        is_elevated: meta.elevated,
        is_windows_app,
    };

    *lock(&CORE_CACHE) = Some(CachedCore {
        root: root_key,
        at_ms: now,
        core: core.clone(),
        display_resolved: meta.display_resolved,
        uwp_resolved,
    });
    Some(core)
}

fn attach_monitor(core: AppCore, mon: Option<MonitorInfo>) -> AppTarget {
    let (monitor_device, monitor_friendly, monitor_height_px) = match mon {
        Some(m) => (m.device_name, m.friendly_name, m.height_px as f64),
        None => (String::new(), String::new(), 0.0),
    };
    AppTarget {
        hwnd: core.hwnd,
        pid: core.pid,
        process_name: core.process_name,
        display_name: core.display_name,
        title: core.title,
        exe_path: core.exe_path,
        monitor_device,
        monitor_friendly,
        monitor_height_px,
        is_elevated: core.is_elevated,
        is_windows_app: core.is_windows_app,
    }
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

fn monitor_for_hm(hmon: HMONITOR, full: bool) -> Option<MonitorInfo> {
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

fn monitor_for_point(x: i32, y: i32, full: bool) -> Option<MonitorInfo> {
    // SAFETY: plain coordinate query.
    let hmon = unsafe { MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST) };
    monitor_for_hm(hmon, full)
}

fn monitor_for_window(hwnd: HWND, full: bool) -> Option<MonitorInfo> {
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
    // SAFETY: `lparam` is the `&mut MonitorEnumState` from `list_monitors`.
    let state = unsafe { &mut *(lparam.0 as *mut MonitorEnumState) };
    let mut mi = MONITORINFOEXW::default();
    mi.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
    // SAFETY: sized MONITORINFOEXW out struct.
    if unsafe { GetMonitorInfoW(hmon, &mut mi.monitorInfo as *mut MONITORINFO) }.as_bool() {
        state.list.push((hmon, mi));
    }
    BOOL(1)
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

/// Display refresh rate of the primary monitor (fallback 60).
pub fn primary_refresh_hz() -> u32 {
    let monitors = list_monitors();
    if let Some(m) = monitors
        .iter()
        .find(|m| m.is_primary)
        .or_else(|| monitors.first())
    {
        if m.refresh_hz > 1 {
            return m.refresh_hz;
        }
    }
    60
}

// ---------------------------------------------------------------------------
// Public app resolution
// ---------------------------------------------------------------------------

/// Resolve the app/window under the cursor with full metadata (version-resource
/// display name, full monitor info, UWP frame-host resolution). For the
/// hook-thread fast path see `app_under_point`.
pub fn app_under_cursor() -> Option<AppTarget> {
    init_dpi_awareness();
    let (x, y) = cursor_position();
    app_under_point_impl(x, y, true)
}

/// Cursor position in physical screen pixels.
pub fn cursor_position() -> (i32, i32) {
    init_dpi_awareness();
    let mut pt = POINT::default();
    // SAFETY: valid out-pointer.
    if unsafe { GetCursorPos(&mut pt) }.is_ok() {
        (pt.x, pt.y)
    } else {
        (0, 0)
    }
}

/// Resolve the app/window at a screen point on the hook-thread fast path.
///
/// Called by the hook callback for physical wheel events (and foreign injected
/// events) with the event's own coordinates. Our own `WHEEL_MARKER` frames never
/// reach this function (`hooks::mouse_hook_proc` skips target/device/modifier
/// resolution for them). The hook path resolves lazily: `display_name` stays the
/// cheap default, the top-level UWP `EnumWindows` scan is skipped (a cached
/// mapping or the cheap child scan is used instead), and the monitor cache entry
/// carries identity/geometry only. Full-resolution callers upgrade all three.
pub(crate) fn app_under_point(x: i32, y: i32) -> Option<AppTarget> {
    app_under_point_impl(x, y, false)
}

fn app_under_point_impl(x: i32, y: i32, full: bool) -> Option<AppTarget> {
    init_dpi_awareness();
    // SAFETY: plain point query; the returned window is only inspected.
    let hwnd = unsafe { WindowFromPoint(POINT { x, y }) };
    if hwnd.0.is_null() {
        return None;
    }
    let root = root_of(hwnd);
    let core = resolve_core(root, full, full)?;
    let mon = monitor_for_point(x, y, full).or_else(|| monitor_for_window(root, full));
    Some(attach_monitor(core, mon))
}

/// Resolve an arbitrary HWND (the root window is used, except for UWP frame
/// hosts where the hosted `CoreWindow` is resolved).
pub fn app_from_hwnd(hwnd: isize) -> Option<AppTarget> {
    init_dpi_awareness();
    if hwnd == 0 {
        return None;
    }
    let h = HWND(hwnd as *mut c_void);
    // SAFETY: IsWindow is a harmless validity query; invalid handles fall through
    // to resolution attempts that simply fail.
    let valid = unsafe { IsWindow(Some(h)) }.as_bool();
    if !valid {
        return None;
    }
    let root = root_of(h);
    let core = resolve_core(root, true, true)?;
    let target = HWND(core.hwnd as *mut c_void);
    let mon = monitor_for_window(root, true).or_else(|| monitor_for_window(target, true));
    Some(attach_monitor(core, mon))
}

/// Resolve the current foreground window/app.
pub fn foreground_app() -> Option<AppTarget> {
    init_dpi_awareness();
    // SAFETY: plain query; null means no foreground window (e.g. locked desktop).
    let fg = unsafe { GetForegroundWindow() };
    if fg.0.is_null() {
        return None;
    }
    app_from_hwnd(fg.0 as isize)
}

/// Refresh rate of the monitor under the cursor (fallback: primary, then 60).
pub fn cursor_refresh_hz() -> u32 {
    let (x, y) = cursor_position();
    if let Some(m) = monitor_for_point(x, y, true) {
        if m.refresh_hz > 1 {
            return m.refresh_hz;
        }
    }
    primary_refresh_hz()
}

// ---------------------------------------------------------------------------
// Running apps
// ---------------------------------------------------------------------------

struct WindowEnumState {
    items: Vec<(HWND, u32, String)>,
}

/// Shell/desktop windows that are never useful in an app picker.
///
/// `Windows.UI.Core.CoreWindow` is deliberately NOT listed: on Windows 11 a UWP
/// app's real window is a top-level CoreWindow owned by the app process (e.g.
/// `SystemSettings.exe`), so it is a genuine running-app candidate and is
/// filtered by the shell-host process list instead.
fn is_shell_window_class(cls: &str) -> bool {
    const SHELL_CLASSES: &[&str] = &[
        "Progman",
        "WorkerW",
        "Shell_TrayWnd",
        "Shell_SecondaryTrayWnd",
        "ApplicationManager_DesktopShellWindow",
        "ForegroundStaging",
        "MultitaskingViewFrame",
        "Shell_InputSwitchTopLevelWindow",
        "TaskListThumbnailWnd",
        "NotifyIconOverflowWindow",
        "TopLevelWindowForOverflowXamlIsland",
        "SysShadow",
        "tooltips_class32",
    ];
    SHELL_CLASSES.iter().any(|c| cls.eq_ignore_ascii_case(c))
        || cls
            .to_ascii_lowercase()
            .starts_with("xamlexplorerhostislandwindow")
        || cls.eq_ignore_ascii_case("Windows.UI.Composition.DesktopWindowContentBridge")
}

/// WebView2's internal top-level helper window is titled `wv_<digits>`; it is
/// not a user-facing app window (the host app's own window is listed instead).
fn is_internal_webview_window(process_name: &str, title: &str) -> bool {
    if !process_name.eq_ignore_ascii_case("msedgewebview2.exe") {
        return false;
    }
    match title.trim().strip_prefix("wv_") {
        Some(rest) => !rest.is_empty() && rest.chars().all(|c| c.is_ascii_digit()),
        None => false,
    }
}

/// Shell/OS processes that are never useful in an app picker (Start/Search/
/// input/experience hosts, the UWP frame host itself, and OS core processes).
fn is_shell_host_process(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    matches!(
        name.as_str(),
        "applicationframehost.exe"
            | "startmenuexperiencehost.exe"
            | "searchhost.exe"
            | "shellexperiencehost.exe"
            | "textinputhost.exe"
            | "lockapp.exe"
            | "sihost.exe"
            | "dwm.exe"
            | "csrss.exe"
            | "winlogon.exe"
            | "logonui.exe"
            | "runtimebroker.exe"
            | "smartscreen.exe"
            | "searchapp.exe"
            | "inkinputhost.exe"
    )
}

unsafe extern "system" fn enum_running_window_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // SAFETY: `lparam` is the `&mut WindowEnumState` from `list_running_apps`.
    let state = unsafe { &mut *(lparam.0 as *mut WindowEnumState) };
    // SAFETY: plain window queries; all handles come from EnumWindows.
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            return BOOL(1);
        }
    }
    let cls = class_name(hwnd);
    if is_shell_window_class(&cls) {
        return BOOL(1);
    }
    let title = window_title(hwnd);
    let title = title.trim();
    if title.is_empty() {
        return BOOL(1);
    }
    let pid = window_pid(hwnd);
    if pid != 0 {
        state.items.push((hwnd, pid, title.to_owned()));
    }
    BOOL(1)
}

/// Running user-facing apps for pickers: visible top-level windows with a
/// non-empty title, resolved through the same UWP/process logic as the hook,
/// skipping our own process and shell windows, deduped by executable name and
/// sorted by display name.
pub fn list_running_apps() -> Vec<RunningApp> {
    init_dpi_awareness();
    let mut state = WindowEnumState { items: Vec::new() };
    // SAFETY: callback only writes into `state`, which outlives the call. We
    // always return TRUE from the callback so EnumWindows does not error out.
    let _ = unsafe {
        EnumWindows(
            Some(enum_running_window_proc),
            LPARAM(&mut state as *mut WindowEnumState as isize),
        )
    };

    let me = current_pid();
    let mut by_process: HashMap<String, RunningApp> = HashMap::new();
    for (hwnd, _pid, window_title_text) in state.items {
        let Some(core) = resolve_core(hwnd, true, true) else {
            continue;
        };
        if core.pid == me
            || core.process_name.is_empty()
            || is_shell_host_process(&core.process_name)
        {
            continue;
        }
        let title = if core.title.is_empty() {
            window_title_text
        } else {
            core.title
        };
        if is_internal_webview_window(&core.process_name, &title) {
            continue;
        }
        let candidate = RunningApp {
            pid: core.pid,
            process_name: core.process_name,
            display_name: core.display_name,
            exe_path: core.exe_path.unwrap_or_default(),
            title,
        };
        match by_process.get_mut(&candidate.process_name) {
            None => {
                by_process.insert(candidate.process_name.clone(), candidate);
            }
            Some(existing) => {
                // Keep the first (topmost) window, but prefer richer metadata.
                if existing.exe_path.is_empty() && !candidate.exe_path.is_empty() {
                    *existing = candidate;
                } else if existing.exe_path == candidate.exe_path
                    && existing.title.is_empty()
                    && !candidate.title.is_empty()
                {
                    *existing = candidate;
                }
            }
        }
    }

    let mut apps: Vec<RunningApp> = by_process.into_values().collect();
    apps.sort_by(|a, b| {
        a.display_name
            .to_lowercase()
            .cmp(&b.display_name.to_lowercase())
            .then_with(|| a.process_name.cmp(&b.process_name))
            .then_with(|| a.pid.cmp(&b.pid))
    });
    apps
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_and_builtin_process_classification_helpers() {
        // Shell windows: exact class names (case-insensitive), the XAML island
        // prefix and the composition bridge; regular app windows are not shell.
        assert!(is_shell_window_class("Progman"));
        assert!(is_shell_window_class("shell_traywnd"));
        assert!(is_shell_window_class("XamlExplorerHostIslandWindow_1234"));
        assert!(is_shell_window_class(
            "Windows.UI.Composition.DesktopWindowContentBridge"
        ));
        assert!(!is_shell_window_class("Chrome_WidgetWin_1"));
        assert!(!is_shell_window_class(""));

        // Shell/OS host processes (case-insensitive) are filtered from pickers;
        // user apps are not.
        assert!(is_shell_host_process("SearchHost.exe"));
        assert!(is_shell_host_process("applicationframehost.exe"));
        assert!(is_shell_host_process("DWM.EXE"));
        assert!(!is_shell_host_process("chrome.exe"));
        assert!(!is_shell_host_process("smoothscroll-native.exe"));

        // WebView2's internal `wv_<digits>` helper window is filtered only for
        // msedgewebview2.exe; real titles/other owners are kept.
        assert!(is_internal_webview_window("msedgewebview2.exe", "wv_123"));
        assert!(is_internal_webview_window("MSEDGEWEBVIEW2.EXE", " wv_42 "));
        assert!(!is_internal_webview_window("msedgewebview2.exe", "wv_"));
        assert!(!is_internal_webview_window("msedgewebview2.exe", "wv_abc"));
        assert!(!is_internal_webview_window("msedgewebview2.exe", "My App"));
        assert!(!is_internal_webview_window("chrome.exe", "wv_123"));

        // WindowsApps/UWP paths and built-in app names are recognized
        // case-insensitively; ordinary apps are not.
        assert!(path_is_windows_app(
            r"C:\Program Files\WindowsApps\Microsoft.WindowsCalculator_11.0\CalculatorApp.exe"
        ));
        assert!(path_is_windows_app(
            r"c:\program files\windowsapps\foo\app.exe"
        ));
        assert!(!path_is_windows_app(
            r"C:\Program Files\Google\Chrome\chrome.exe"
        ));
        assert!(is_builtin_windows_app_name("Notepad.exe"));
        assert!(is_builtin_windows_app_name("calculatorapp.exe"));
        assert!(is_builtin_windows_app_name("microsoft.photos.exe"));
        assert!(!is_builtin_windows_app_name("chrome.exe"));

        // Executable basename extraction + display-name default mapping.
        assert_eq!(
            file_name_lower(r"C:\Program Files\Google\Chrome\Application\Chrome.EXE"),
            Some("chrome.exe".to_owned())
        );
        assert_eq!(
            file_name_lower("C:/Apps/App.exe"),
            Some("app.exe".to_owned())
        );
        assert_eq!(file_name_lower(r"C:\"), None);
        assert_eq!(default_display_name("notepad.exe"), "Notepad");
        assert_eq!(default_display_name("chrome.exe"), "chrome");
    }
}
