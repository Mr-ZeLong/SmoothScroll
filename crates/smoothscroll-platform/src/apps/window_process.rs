//! Window/process resolution: process-metadata and core caches, the window
//! helpers shared with UWP/running-app resolution, and the public app queries
//! (`app_under_cursor`, `app_under_point`, `app_from_hwnd`, `foreground_app`,
//! `cursor_position`).

use super::monitor::{monitor_for_hm, monitor_for_point, monitor_for_window, primary_refresh_hz};
use super::uwp::{
    find_core_window_child, find_uwp_core_window, lookup_uwp_target, record_uwp_target,
};
use crate::classify::{
    default_display_name, file_name_lower, is_builtin_windows_app_name, path_is_windows_app,
};
use crate::util::{from_wide, init_dpi_awareness, lock, wide};
use crate::{AppTarget, MonitorInfo};
use std::{collections::HashMap, ffi::c_void, mem::size_of, ptr, sync::Arc, sync::Mutex};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, HWND, POINT};
use windows::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTONEAREST};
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
use windows::Win32::UI::WindowsAndMessaging::{
    GetAncestor, GetClassNameW, GetCursorPos, GetForegroundWindow, GetWindowTextLengthW,
    GetWindowTextW, GetWindowThreadProcessId, IsWindow, WindowFromPoint, GA_ROOT,
};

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
pub(super) struct AppCore {
    pub(super) hwnd: isize,
    pub(super) pid: u32,
    pub(super) process_name: String,
    pub(super) display_name: String,
    pub(super) title: String,
    pub(super) exe_path: Option<String>,
    pub(super) is_elevated: bool,
    pub(super) is_windows_app: bool,
}

struct CachedCore {
    root: isize,
    /// PID owning `root` when the entry was built; validated on lookup so a
    /// reused HWND cannot inherit another process's metadata.
    root_pid: u32,
    at_ms: u64,
    core: AppCore,
    display_resolved: bool,
    /// True when UWP frame-host resolution was attempted/final for this entry.
    /// The hook path leaves it false until a full-resolution caller runs.
    uwp_resolved: bool,
}

static CORE_CACHE: Mutex<Option<CachedCore>> = Mutex::new(None);

/// Hook-path target snapshot: `resolve_core` + monitor identity wrapped in an
/// `Arc` and reused while the cursor stays on the same root window/monitor of
/// the same process. On a hit the hook thread only pays `WindowFromPoint`,
/// `GetAncestor`, `MonitorFromPoint` and `GetWindowThreadProcessId` — no
/// string allocation, process lookup or monitor query.
const TARGET_CACHE_TTL_MS: u64 = 800;

struct CachedTarget {
    /// Root window HWND the target was resolved from.
    root: isize,
    /// Monitor HMONITOR under the event point.
    mon: isize,
    /// PID owning `root` (validated on hit so a reused HWND cannot inherit a
    /// stale target; for UWP this is the frame-host PID, not the hosted app).
    pid: u32,
    at_ms: u64,
    target: Arc<AppTarget>,
}

static TARGET_CACHE: Mutex<Option<CachedTarget>> = Mutex::new(None);

// ---------------------------------------------------------------------------
// UTF-16 / window helpers
// ---------------------------------------------------------------------------

pub(super) fn window_title(hwnd: HWND) -> String {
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

pub(super) fn class_name(hwnd: HWND) -> String {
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

pub(super) fn window_pid(hwnd: HWND) -> u32 {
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
pub(super) fn resolve_core(root: HWND, need_display: bool, allow_top_uwp: bool) -> Option<AppCore> {
    let root_key = root.0 as isize;
    let now = crate::monotonic_ms();
    let root_pid = window_pid(root);
    if let Some(cached) = lock(&CORE_CACHE).as_ref() {
        if cached.root == root_key
            && cached.root_pid == root_pid
            && now.saturating_sub(cached.at_ms) < CORE_CACHE_TTL_MS
            && (cached.display_resolved || !need_display)
            && (cached.uwp_resolved || !allow_top_uwp)
        {
            return Some(cached.core.clone());
        }
    }

    let root_class = class_name(root);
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
        root_pid,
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
///
/// The hook callback itself uses [`app_under_point_arc`] so repeat events can
/// share one cached `Arc<AppTarget>`; this wrapper returns an owned target.
pub(crate) fn app_under_point(x: i32, y: i32) -> Option<AppTarget> {
    app_under_point_impl(x, y, false)
}

/// Hook-thread target resolution returning the shared cached target.
///
/// Same lazy semantics as [`app_under_point`] on a miss, but the resolved
/// `AppTarget` is cached behind `Arc` while the cursor stays on the same root
/// window, monitor and process (TTL [`TARGET_CACHE_TTL_MS`]). Repeat physical
/// wheel events therefore return an `Arc::clone` with no String allocations.
pub(crate) fn app_under_point_arc(x: i32, y: i32) -> Option<Arc<AppTarget>> {
    init_dpi_awareness();
    // SAFETY: plain point query; the returned window is only inspected.
    let hwnd = unsafe { WindowFromPoint(POINT { x, y }) };
    if hwnd.0.is_null() {
        return None;
    }
    let root = root_of(hwnd);
    let root_key = root.0 as isize;
    let root_pid = window_pid(root);
    // SAFETY: plain coordinate query; a null HMONITOR only means no cache hit.
    let hmon = unsafe { MonitorFromPoint(POINT { x, y }, MONITOR_DEFAULTTONEAREST) };
    let mon_key = hmon.0 as isize;
    let now = crate::monotonic_ms();

    {
        let guard = lock(&TARGET_CACHE);
        if let Some(cached) = guard.as_ref() {
            if cached.root == root_key
                && cached.mon == mon_key
                && now.saturating_sub(cached.at_ms) < TARGET_CACHE_TTL_MS
                && root_pid == cached.pid
            {
                return Some(Arc::clone(&cached.target));
            }
        }
    }

    let core = resolve_core(root, false, false)?;
    let mon = monitor_for_hm(hmon, false).or_else(|| monitor_for_window(root, false));
    let target = Arc::new(attach_monitor(core, mon));
    *lock(&TARGET_CACHE) = Some(CachedTarget {
        root: root_key,
        mon: mon_key,
        pid: root_pid,
        at_ms: now,
        target: Arc::clone(&target),
    });
    Some(target)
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
    let fg = foreground_window_hwnd();
    if fg == 0 {
        return None;
    }
    app_from_hwnd(fg)
}

/// Raw HWND of the current foreground window (`0` when there is none, e.g.
/// the locked desktop).
pub fn foreground_window_hwnd() -> isize {
    // SAFETY: plain query; null means no foreground window (e.g. locked desktop).
    unsafe {
        let fg = GetForegroundWindow();
        if fg.0.is_null() {
            0
        } else {
            fg.0 as isize
        }
    }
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
