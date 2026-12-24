//! UWP frame-host resolution: find the hosted `Windows.UI.Core.CoreWindow` for
//! an `ApplicationFrameWindow` (child on Windows 10, same-titled top-level
//! CoreWindow owned by the app process on Windows 11) and cache the mapping for
//! the hook fast path.

use super::window_process::{class_name, window_pid, window_title};
use crate::util::lock;
use std::{collections::HashMap, ffi::c_void, sync::Mutex};
use windows::core::BOOL;
use windows::Win32::Foundation::{HWND, LPARAM, RECT};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, EnumWindows, GetWindowRect, IsWindow, IsWindowVisible,
};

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
// UWP frame-host resolution
// ---------------------------------------------------------------------------

struct CoreSearch {
    root_pid: u32,
    found: Option<(HWND, u32)>,
}

unsafe extern "system" fn enum_child_core_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // A panic inside the callback body must never unwind across the FFI
    // boundary; treat it as "skip this child and keep enumerating".
    crate::util::guard_ffi(BOOL(1), || unsafe {
        // SAFETY: `lparam` is the `&mut CoreSearch` passed by `find_core_window`,
        // which outlives the EnumChildWindows call.
        let search = &mut *(lparam.0 as *mut CoreSearch);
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
    })
}

/// For an `ApplicationFrameHost.exe` frame window, find the hosted app's
/// `Windows.UI.Core.CoreWindow` child (owned by a different PID).
///
/// Windows 10 hosts the CoreWindow as a child of the frame window. On Windows
/// 11 (22H2+) the app's CoreWindow is instead a separate top-level window owned
/// by the app process (the same title, overlapping the frame); the frame's only
/// children are `ApplicationFrameTitleBarWindow`/`ApplicationFrameInputSinkWindow`.
pub(super) fn find_core_window_child(root: HWND) -> Option<(HWND, u32)> {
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
    // A panic inside the callback body must never unwind across the FFI
    // boundary; treat it as "skip this window and keep enumerating".
    crate::util::guard_ffi(BOOL(1), || unsafe {
        // SAFETY: `lparam` is the `&mut TopCoreSearch` passed by `find_uwp_core_window`.
        let search = &mut *(lparam.0 as *mut TopCoreSearch);
        // SAFETY: plain window queries on handles supplied by EnumWindows.
        if !IsWindowVisible(hwnd).as_bool() {
            return BOOL(1);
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
        let _ = GetWindowRect(hwnd, &mut rect);
        let root_area = rect_area(&search.root_rect).max(1);
        let overlap = rect_intersection_area(&rect, &search.root_rect);
        // Title match is required (safe against shell frames with odd rects); the
        // overlap ratio only picks the best among same-titled windows.
        let score = overlap * 1000 / root_area;
        if search.best.map(|(s, _, _)| score > s).unwrap_or(true) {
            search.best = Some((score, hwnd, pid));
        }
        BOOL(1)
    })
}

/// Resolve a frame-host window to the hosted app's CoreWindow: child first
/// (Windows 10), then a top-level `Windows.UI.Core.CoreWindow` with the same
/// title owned by a different process (Windows 11).
pub(super) fn find_uwp_core_window(root: HWND, root_pid: u32, title: &str) -> Option<(HWND, u32)> {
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

pub(super) fn record_uwp_target(
    root_key: isize,
    title: &str,
    child: HWND,
    child_pid: u32,
    now: u64,
) {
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
pub(super) fn lookup_uwp_target(root_key: isize, title: &str, now: u64) -> Option<(HWND, u32)> {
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
