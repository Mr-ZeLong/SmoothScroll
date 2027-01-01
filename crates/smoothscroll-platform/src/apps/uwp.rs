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
/// Max age of a cached frame-host -> hosted-`CoreWindow` mapping for
/// full-resolution callers. Hook-path reuse is additionally capped at the
/// short hook-target TTL (see [`lookup_uwp_target`]).
pub(super) const UWP_CACHE_TTL_MS: u64 = 10_000;
const UWP_CACHE_LIMIT: usize = 8;
/// Minimum spacing between hook-path full `find_uwp_core_window` re-resolves
/// for one frame root when its cached mapping is stale or missing. Kept below
/// [`super::window_process::TARGET_CACHE_TTL_MS`] (800 ms) so a successful
/// Win11 mapping refresh is never blocked when the hook-path mapping expires;
/// the throttle only prevents a frame with no resolvable CoreWindow from
/// running a top-level `EnumWindows` scan on every wheel event.
pub(super) const UWP_HOOK_REFRESH_THROTTLE_MS: u64 = 500;

/// Last hook-path full-refresh attempt per frame root (`monotonic_ms`).
static UWP_HOOK_REFRESH_AT: Mutex<Option<HashMap<isize, u64>>> = Mutex::new(None);

/// Pure throttle predicate for hook-path full UWP re-resolution.
pub(super) fn hook_uwp_refresh_due(
    last_attempt_ms: Option<u64>,
    now: u64,
    throttle_ms: u64,
) -> bool {
    match last_attempt_ms {
        None => true,
        Some(at) => now.saturating_sub(at) >= throttle_ms,
    }
}

/// Check-and-record a hook-path full-refresh attempt in `map`. Returns true
/// when the attempt is allowed; records `now` so concurrent/repeated hook
/// events are throttled. Evicts stale throttle entries (and the oldest if the
/// map is full) so evicted roots simply refresh again later.
pub(super) fn try_record_hook_uwp_refresh(
    map: &mut HashMap<isize, u64>,
    root_key: isize,
    now: u64,
    throttle_ms: u64,
) -> bool {
    if !hook_uwp_refresh_due(map.get(&root_key).copied(), now, throttle_ms) {
        return false;
    }
    if map.len() >= UWP_CACHE_LIMIT && !map.contains_key(&root_key) {
        map.retain(|_, at| now.saturating_sub(*at) < throttle_ms);
        if map.len() >= UWP_CACHE_LIMIT {
            if let Some(oldest) = map.iter().min_by_key(|(_, at)| **at).map(|(key, _)| *key) {
                map.remove(&oldest);
            }
        }
    }
    map.insert(root_key, now);
    true
}

/// Process-global throttled hook-path full UWP refresh check.
pub(super) fn begin_hook_uwp_refresh(root_key: isize, now: u64) -> bool {
    let mut guard = lock(&UWP_HOOK_REFRESH_AT);
    let map = guard.get_or_insert_with(HashMap::new);
    try_record_hook_uwp_refresh(map, root_key, now, UWP_HOOK_REFRESH_THROTTLE_MS)
}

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
    /// First matching CoreWindow child that is not visible; used only when no
    /// visible child exists (a re-hosted frame's previous child is often left
    /// hidden rather than destroyed, and must not shadow the current one).
    hidden: Option<(HWND, u32)>,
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
                // Prefer the visible hosted CoreWindow; a hidden one is only a
                // fallback for the case where no visible child is enumerated.
                if IsWindowVisible(hwnd).as_bool() {
                    search.found = Some((hwnd, pid));
                    return BOOL(0);
                }
                if search.hidden.is_none() {
                    search.hidden = Some((hwnd, pid));
                }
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
        hidden: None,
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
    search.found.or(search.hidden)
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
/// only while the frame title still matches, the mapping is younger than
/// `max_age_ms`, and the child window still exists, is visible and still
/// belongs to the recorded PID.
///
/// `max_age_ms` is [`UWP_CACHE_TTL_MS`] for full-resolution callers and the
/// short hook-target TTL for the hook path, so a stale mapping (e.g. a
/// same-title re-host whose previous hosted child is still alive) cannot be
/// served past one hook-target TTL.
pub(super) fn lookup_uwp_target(
    root_key: isize,
    title: &str,
    now: u64,
    max_age_ms: u64,
) -> Option<(HWND, u32)> {
    let entry = {
        let guard = lock(&UWP_CACHE);
        guard.as_ref()?.get(&root_key)?.clone()
    };
    let child = HWND(entry.child_hwnd as *mut c_void);
    // SAFETY: harmless handle queries; a stale handle simply fails the checks.
    let child_alive = unsafe { IsWindow(Some(child)) }.as_bool();
    let child_visible = child_alive && unsafe { IsWindowVisible(child) }.as_bool();
    let child_pid = if child_alive { window_pid(child) } else { 0 };
    if !uwp_mapping_usable(
        &entry.title,
        title,
        entry.at_ms,
        now,
        max_age_ms,
        child_alive,
        child_visible,
        child_pid,
        entry.child_pid,
    ) {
        return None;
    }
    Some((child, entry.child_pid))
}

/// True when a recorded frame title matches the current frame title.
///
/// An empty recorded title only matches another empty title: an entry captured
/// while the frame was title-less must not claim a titled app (which would let
/// a re-hosted frame keep serving the previous hosted child for the full cache
/// TTL).
pub(super) fn uwp_title_matches(recorded_title: &str, current_title: &str) -> bool {
    let recorded = recorded_title.trim();
    let current = current_title.trim();
    if recorded.is_empty() {
        return current.is_empty();
    }
    current.eq_ignore_ascii_case(recorded)
}

/// Pure reuse predicate for a cached frame-host -> hosted-`CoreWindow`
/// mapping (see [`lookup_uwp_target`]).
///
/// The mapping is reusable only when it is younger than `max_age_ms`, the
/// title still matches, the child still exists, the child is visible (a
/// re-hosted frame hides/cloaks the previous child) and the child is still
/// owned by the recorded PID.
#[allow(clippy::too_many_arguments)]
pub(super) fn uwp_mapping_usable(
    recorded_title: &str,
    current_title: &str,
    at_ms: u64,
    now: u64,
    max_age_ms: u64,
    child_alive: bool,
    child_visible: bool,
    child_pid: u32,
    recorded_pid: u32,
) -> bool {
    now.saturating_sub(at_ms) < max_age_ms
        && uwp_title_matches(recorded_title, current_title)
        && child_alive
        && child_visible
        && child_pid == recorded_pid
}

#[cfg(test)]
mod tests {
    use super::*;

    /// PS-7: an empty recorded title is not a wildcard; only an empty current
    /// title matches it. Non-empty titles match case-insensitively and trimmed.
    #[test]
    fn uwp_title_matches_requires_titles_to_agree_and_never_wildcards() {
        assert!(uwp_title_matches("Settings", "Settings"));
        assert!(uwp_title_matches("Settings", " settings "));
        assert!(uwp_title_matches(" 设置 ", "设置"));
        assert!(!uwp_title_matches("Settings", "Calculator"));
        // An empty record only matches an empty current title (a title-less
        // entry cannot claim a titled app).
        assert!(uwp_title_matches("", ""));
        assert!(uwp_title_matches("  ", ""));
        assert!(!uwp_title_matches("", "Settings"));
        assert!(!uwp_title_matches("   ", "Settings"));
        assert!(!uwp_title_matches("Settings", ""));
    }

    /// PS-7: mapping reuse requires age < max_age, matching title, live +
    /// visible child and matching owner PID. The hook path's short TTL bounds
    /// stale-child reuse to one target-cache TTL while full callers may reuse
    /// the longer UWP cache TTL.
    #[test]
    fn uwp_mapping_usable_enforces_age_title_visibility_and_pid() {
        let fresh = |now: u64, max_age: u64| {
            uwp_mapping_usable(
                "Settings", "Settings", 1_000, now, max_age, true, true, 99, 99,
            )
        };
        // Full caller: 10 s TTL; hook path: 800 ms TTL.
        assert!(fresh(1_100, UWP_CACHE_TTL_MS));
        assert!(fresh(10_999, UWP_CACHE_TTL_MS));
        assert!(!fresh(11_000, UWP_CACHE_TTL_MS));
        assert!(fresh(1_799, 800));
        assert!(!fresh(1_800, 800), "hook-path reuse must not exceed 800 ms");
        // Clock skew before the recorded timestamp saturates to fresh.
        assert!(fresh(999, 800));

        // Re-host scenario A: previous child destroyed or hidden -> miss.
        assert!(!uwp_mapping_usable(
            "Settings", "Settings", 1_000, 1_100, 800, false, false, 0, 99
        ));
        assert!(!uwp_mapping_usable(
            "Settings", "Settings", 1_000, 1_100, 800, true, false, 99, 99
        ));
        // Re-host scenario B: cached child HWND now owned by another PID.
        assert!(!uwp_mapping_usable(
            "Settings", "Settings", 1_000, 1_100, 800, true, true, 100, 99
        ));
        // Re-host scenario C: frame re-hosted to a different app -> title
        // mismatch; a title-less record cannot match a titled app.
        assert!(!uwp_mapping_usable(
            "Settings",
            "Calculator",
            1_000,
            1_100,
            800,
            true,
            true,
            99,
            99
        ));
        assert!(!uwp_mapping_usable(
            "", "Settings", 1_000, 1_100, 800, true, true, 99, 99
        ));
        // Same-title re-host: at 800 ms the mapping is rejected by age even
        // though the old child is (pathologically) still alive and visible.
        assert!(!uwp_mapping_usable(
            "Settings", "Settings", 1_000, 1_800, 800, true, true, 99, 99
        ));
    }

    /// Hook-path full UWP refresh throttle: a stale Win11 mapping triggers a
    /// full `find_uwp_core_window` resolve at most once per throttle interval
    /// (500 ms < the 800 ms hook-target TTL, so the next expiry is never
    /// blocked); a missing mapping is retried only after the throttle and the
    /// throttle map stays bounded.
    #[test]
    fn hook_uwp_refresh_throttle_allows_stale_refresh_and_limits_scans() {
        let throttle = UWP_HOOK_REFRESH_THROTTLE_MS;
        assert!(throttle <= 800, "throttle must not exceed the hook TTL");
        assert!(hook_uwp_refresh_due(None, 1_000, throttle));
        assert!(!hook_uwp_refresh_due(
            Some(1_000),
            1_000 + throttle - 1,
            throttle
        ));
        assert!(hook_uwp_refresh_due(
            Some(1_000),
            1_000 + throttle,
            throttle
        ));
        // Clock skew before the recorded attempt saturates to not-due.
        assert!(!hook_uwp_refresh_due(Some(1_000), 999, throttle));

        let mut map = HashMap::new();
        assert!(try_record_hook_uwp_refresh(&mut map, 0x10, 1_000, throttle));
        assert!(!try_record_hook_uwp_refresh(
            &mut map, 0x10, 1_100, throttle
        ));
        assert!(try_record_hook_uwp_refresh(
            &mut map,
            0x10,
            1_000 + throttle,
            throttle
        ));
        // Independent root gets its own throttle slot.
        assert!(try_record_hook_uwp_refresh(&mut map, 0x20, 1_100, throttle));

        // Bounded map: stale entries are pruned once the limit is reached.
        let mut map = HashMap::new();
        for i in 0..(UWP_CACHE_LIMIT as isize + 4) {
            assert!(try_record_hook_uwp_refresh(
                &mut map,
                i + 1,
                i as u64 * throttle,
                throttle
            ));
        }
        assert!(
            map.len() <= UWP_CACHE_LIMIT,
            "throttle map must stay bounded, got {}",
            map.len()
        );
    }
}
