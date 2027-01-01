//! Window/process resolution: process-metadata and core caches, the window
//! helpers shared with UWP/running-app resolution, and the public app queries
//! (`app_under_cursor`, `app_under_point`, `app_from_hwnd`, `foreground_app`,
//! `cursor_position`).

use super::monitor::{monitor_for_hm, monitor_for_point, monitor_for_window, primary_refresh_hz};
use super::uwp::{
    begin_hook_uwp_refresh, find_core_window_child, find_uwp_core_window, lookup_uwp_target,
    record_uwp_target, UWP_CACHE_TTL_MS,
};
use super::{display_cache_generation, fill_generation_current};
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
    GetWindowTextW, GetWindowThreadProcessId, IsWindow, IsWindowVisible, WindowFromPoint, GA_ROOT,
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
    /// monotonic_ms of the last successful creation-time validation (or entry
    /// build). Re-opens the process at most once per
    /// [`PROCESS_REVALIDATE_GRACE_MS`] grace window.
    validated_at_ms: u64,
    /// monotonic_ms when the entry was built (fallback TTL when the creation
    /// time cannot be read, e.g. protected/SYSTEM processes).
    at_ms: u64,
}

const PROCESS_CACHE_LIMIT: usize = 512;
/// Fallback max age for a cached process identity when creation-time
/// validation is impossible (protected processes cannot be opened).
const PROCESS_CACHE_TTL_MS: u64 = 30_000;
/// Maximum age of a successful creation-time validation before the process is
/// re-opened (`OpenProcess` + `GetProcessTimes`). Warm hook/UI lookups within
/// this window trust the cached identity; PID reuse or process exit is still
/// detected as soon as the window expires, so the stale window is bounded.
const PROCESS_REVALIDATE_GRACE_MS: u64 = 2_000;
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
    /// True when the root is a UWP frame host (`ApplicationFrameWindow` class
    /// or an `ApplicationFrameHost.exe`-owned window). Such a root identifies
    /// the shared frame host, not the hosted app, so it must never be cached by
    /// root HWND/PID identity (see [`AppCore::is_uwp_frame_host`]).
    pub(super) uwp_frame_host: bool,
}

impl AppCore {
    /// True when this resolution is a UWP frame-host target that must not be
    /// stored in, or served from, the root-keyed caches (`CORE_CACHE` /
    /// `TARGET_CACHE`).
    ///
    /// `root_key` is the root window the resolution started from. A target is
    /// treated as a UWP frame host when the frame-host branch ran
    /// (`uwp_frame_host`), when the hosted `CoreWindow` differs from the root
    /// (`hwnd != root_key`), or when the target process is
    /// `ApplicationFrameHost.exe` (the frame-host fallback when no child could
    /// be resolved).
    ///
    /// Standalone `Windows.UI.Core.CoreWindow` roots on Windows 11 are *not*
    /// frame hosts: the root is owned by the app's own process, so root HWND +
    /// root PID remain unique per app and those targets stay cacheable.
    fn is_uwp_frame_host(&self, root_key: isize) -> bool {
        self.uwp_frame_host
            || self.hwnd != root_key
            || self
                .process_name
                .eq_ignore_ascii_case("applicationframehost.exe")
    }
}

struct CachedCore {
    root: isize,
    /// PID owning `root` when the entry was built; validated on lookup so a
    /// reused HWND cannot inherit another process's metadata.
    root_pid: u32,
    at_ms: u64,
    core: AppCore,
    display_resolved: bool,
}

static CORE_CACHE: Mutex<Option<CachedCore>> = Mutex::new(None);

/// Cache-hit predicate for `CORE_CACHE`.
///
/// UWP frame-host entries are never served: the root HWND and shared
/// `ApplicationFrameHost.exe` PID survive a re-host of another app, so a cached
/// hosted child would go stale within the TTL. They are not stored either (see
/// `resolve_core`), making the UWP guard here defence-in-depth. Non-UWP entries
/// keep the existing root + root-PID + TTL + display-upgrade checks.
fn core_cache_hit(
    cached: &CachedCore,
    root_key: isize,
    root_pid: u32,
    now: u64,
    need_display: bool,
) -> bool {
    !cached.core.is_uwp_frame_host(cached.root)
        && cached.root == root_key
        && cached.root_pid == root_pid
        && now.saturating_sub(cached.at_ms) < CORE_CACHE_TTL_MS
        && (cached.display_resolved || !need_display)
}

/// Hook-path target snapshot: `resolve_core` + monitor identity wrapped in an
/// `Arc` and reused while the cursor stays on the same root window/monitor of
/// the same process. On a hit the hook thread only pays `WindowFromPoint`,
/// `GetAncestor`, `MonitorFromPoint` and `GetWindowThreadProcessId` — no
/// string allocation, process lookup or monitor query. Only non-UWP root
/// targets are stored here; UWP frame-host targets live in the stricter
/// [`UWP_TARGET_CACHE`] below (see [`AppCore::is_uwp_frame_host`]).
const TARGET_CACHE_TTL_MS: u64 = 800;

struct CachedTarget {
    /// Root window HWND the target was resolved from.
    root: isize,
    /// Monitor HMONITOR under the event point.
    mon: isize,
    /// PID owning `root` (validated on hit so a reused HWND cannot inherit a
    /// stale target).
    pid: u32,
    at_ms: u64,
    target: Arc<AppTarget>,
}

static TARGET_CACHE: Mutex<Option<CachedTarget>> = Mutex::new(None);

/// Cache-hit predicate for `TARGET_CACHE`.
///
/// Beyond the root/monitor/PID/TTL identity check, a hit is only served for a
/// stored non-UWP target whose window is the root itself. UWP frame-host
/// targets are never stored; the extra guards are defence-in-depth so a stale
/// hosted child can never be served for a reused frame root even if one were
/// ever inserted.
fn target_cache_hit(
    cached: &CachedTarget,
    root_key: isize,
    mon_key: isize,
    root_pid: u32,
    now: u64,
) -> bool {
    cached.target.hwnd == cached.root
        && !cached
            .target
            .process_name
            .eq_ignore_ascii_case("applicationframehost.exe")
        && cached.root == root_key
        && cached.mon == mon_key
        && root_pid == cached.pid
        && now.saturating_sub(cached.at_ms) < TARGET_CACHE_TTL_MS
}

/// Validated hook-path cache for UWP frame-host targets.
///
/// `TARGET_CACHE`/`CORE_CACHE` intentionally never store frame-host entries:
/// the `ApplicationFrameWindow` root HWND and shared `ApplicationFrameHost.exe`
/// PID survive a re-host of another app. This cache may hold a **resolved
/// hosted child** target, but only behind stricter validation on every lookup:
/// same frame root + frame-host PID + monitor + TTL, and the hosted
/// `CoreWindow` child handle still exists (`IsWindow`), is visible
/// (`IsWindowVisible`) and is still owned by the recorded child PID. A re-host
/// destroys or hides the previous hosted child (so `IsWindow`/`IsWindowVisible`
/// fail) and gives the new hosted app a different child window/PID, so the
/// cache misses and re-resolves; the shared frame-host fallback (no child
/// resolved) is never cached.
///
/// Deliberately **no per-hit title read**: the frame title was previously read
/// with `GetWindowText*` on every hit, a cross-process user32 call on the global
/// hook thread. Re-host detection relies on the hosted child's HWND/PID
/// identity and visibility (which change on re-host), the short
/// [`TARGET_CACHE_TTL_MS`] bound, and the hook-path mapping lookup being capped
/// at the same TTL: even if a pathological re-host left the old child window
/// alive and visible and the new hosted process reused both its HWND value and
/// PID within the TTL, the stale target can be served for at most one TTL
/// after which [`lookup_uwp_target`] rejects the old mapping by age and the
/// frame falls back to a fresh child scan. The fallback frame-host target is
/// never cached.
///
/// On a hit the hook thread pays only cheap handle queries (`IsWindow`,
/// `IsWindowVisible` + `GetWindowThreadProcessId`) and an `Arc::clone`.
struct CachedUwpTarget {
    /// Frame root HWND (`ApplicationFrameWindow`) the target was resolved from.
    root: isize,
    /// PID owning the frame root (shared `ApplicationFrameHost.exe`).
    root_pid: u32,
    /// Monitor HMONITOR under the event point.
    mon: isize,
    /// Resolved hosted child HWND (`core.hwnd`).
    child_hwnd: isize,
    /// PID owning the hosted child (`core.pid`); distinct from `root_pid`.
    child_pid: u32,
    at_ms: u64,
    target: Arc<AppTarget>,
}

static UWP_TARGET_CACHE: Mutex<Option<CachedUwpTarget>> = Mutex::new(None);

/// Pure cache-hit predicate for [`UWP_TARGET_CACHE`].
///
/// `child_alive` / `child_pid` are the caller's `IsWindow` + owning-PID check
/// for the cached hosted child. Keeping these as parameters makes the re-host
/// safety rules unit-testable without Win32: a re-hosted frame's previous
/// child is gone or its window/PID changed, so it cannot be served from the
/// cache. No frame-title read is involved (see [`CachedUwpTarget`]).
#[allow(
    clippy::too_many_arguments,
    reason = "cache-hit predicate keeps every cached field and caller check explicit for re-host safety"
)]
fn uwp_target_cache_hit(
    cached: &CachedUwpTarget,
    root_key: isize,
    root_pid: u32,
    mon_key: isize,
    now: u64,
    child_alive: bool,
    child_visible: bool,
    child_pid: u32,
) -> bool {
    cached.root == root_key
        && cached.root_pid == root_pid
        && cached.mon == mon_key
        && now.saturating_sub(cached.at_ms) < TARGET_CACHE_TTL_MS
        && child_alive
        && child_visible
        && child_pid == cached.child_pid
}

/// Whether a UWP frame-host resolution may be stored in [`UWP_TARGET_CACHE`].
///
/// Only a resolved hosted child (a different window/PID than the frame host)
/// is cacheable. The shared frame-host fallback (no child resolved, e.g.
/// during a transition) is always re-resolved.
fn uwp_target_cacheable(root_key: isize, root_pid: u32, target: &AppTarget) -> bool {
    target.hwnd != root_key && target.pid != root_pid
}

/// Held locks for both hook-path target caches.
///
/// [`super::monitor::invalidate_monitor_cache`] holds these while it advances
/// the shared display-cache generation and clears the caches, so a target
/// reader/fill is serialized with the invalidation: it either completes before
/// the invalidation (then its entry is cleared) or observes the new generation
/// and rejects the fill.
pub(super) struct TargetCacheLocks {
    target: std::sync::MutexGuard<'static, Option<CachedTarget>>,
    uwp: std::sync::MutexGuard<'static, Option<CachedUwpTarget>>,
}

impl TargetCacheLocks {
    pub(super) fn clear(&mut self) {
        *self.target = None;
        *self.uwp = None;
    }
}

/// Lock both hook-path target caches (`TARGET_CACHE` then `UWP_TARGET_CACHE`).
///
/// Lock order: monitor -> primary -> target -> uwp; no reader takes these in
/// the reverse order (they hold at most one cache lock at a time).
pub(super) fn lock_target_caches() -> TargetCacheLocks {
    TargetCacheLocks {
        target: lock(&TARGET_CACHE),
        uwp: lock(&UWP_TARGET_CACHE),
    }
}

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
                let max = (val_len as usize).clamp(1, 1024);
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

/// True while the last successful creation-time validation is still within the
/// [`PROCESS_REVALIDATE_GRACE_MS`] grace window (no need to re-open the
/// process). Saturating subtraction treats a clock skew before
/// `validated_at_ms` as fresh.
fn process_validation_fresh(validated_at_ms: u64, now: u64) -> bool {
    now.saturating_sub(validated_at_ms) < PROCESS_REVALIDATE_GRACE_MS
}

/// Validate a cached process identity, re-reading the process creation time at
/// most once per [`PROCESS_REVALIDATE_GRACE_MS`].
///
/// * `Some(ct)` entry: within the grace window the cached identity is accepted
///   without opening the process; after the grace window `read_creation_time`
///   is called once and the entry is accepted only when it still reports the
///   same creation time (PID reuse or a now-unreadable/exited process rejects
///   the entry, so it is rebuilt).
/// * `None` entry (protected/SYSTEM target that could never be opened): fixed
///   [`PROCESS_CACHE_TTL_MS`] age check, never opens the process.
///
/// Returns `(identity_ok, fresh_validated_at)`: `fresh_validated_at` is
/// `Some(now)` when the creation time was just re-read and matched, so the
/// caller can persist the new validation timestamp without a second open.
fn process_identity_check(
    cached_creation_time: Option<u64>,
    validated_at_ms: u64,
    at_ms: u64,
    now: u64,
    read_creation_time: impl FnOnce() -> Option<u64>,
) -> (bool, Option<u64>) {
    match cached_creation_time {
        Some(cached_ct) => {
            if process_validation_fresh(validated_at_ms, now) {
                (true, None)
            } else if read_creation_time() == Some(cached_ct) {
                (true, Some(now))
            } else {
                (false, None)
            }
        }
        None => (now.saturating_sub(at_ms) < PROCESS_CACHE_TTL_MS, None),
    }
}

/// Whether `candidate` may replace `existing` in [`PROCESS_CACHE`].
///
/// Never overwrite a newer entry (`existing.at_ms > candidate.at_ms`, or a
/// newer validation timestamp for the same process identity) and never
/// downgrade a display-resolved entry to a slim one for the same process
/// identity. A different process identity (PID reused, newer `creation_time`)
/// may replace an older entry.
fn process_entry_may_replace(existing: &ProcessMeta, candidate: &ProcessMeta) -> bool {
    if existing.at_ms > candidate.at_ms {
        return false;
    }
    if existing.creation_time == candidate.creation_time {
        if existing.display_resolved && !candidate.display_resolved {
            return false;
        }
        if existing.validated_at_ms > candidate.validated_at_ms {
            return false;
        }
    }
    true
}

/// True when a cached process entry is past the fallback cache TTL since its
/// last validation/build (used for cache eviction; `validated_at_ms` is
/// refreshed by creation-time validation).
fn process_meta_expired(meta: &ProcessMeta, now: u64) -> bool {
    let anchored = meta.validated_at_ms.max(meta.at_ms);
    now.saturating_sub(anchored) >= PROCESS_CACHE_TTL_MS
}

/// Make room in the process metadata cache without wiping every entry:
/// drop expired entries first, then evict the oldest entry (by `at_ms`) one at
/// a time until below `limit`. Called when the cache has reached its limit.
fn evict_process_cache(map: &mut HashMap<u32, Arc<ProcessMeta>>, now: u64, limit: usize) {
    if map.len() < limit {
        return;
    }
    map.retain(|_, meta| !process_meta_expired(meta, now));
    while map.len() >= limit {
        let oldest = map
            .iter()
            .min_by_key(|(_, meta)| meta.at_ms)
            .map(|(pid, _)| *pid);
        match oldest {
            Some(pid) => {
                map.remove(&pid);
            }
            None => break,
        }
    }
}

/// Cached identity lookup with PID-reuse validation:
/// * entry has a creation time -> it must still be readable and equal; the
///   check re-opens the process at most once per
///   [`PROCESS_REVALIDATE_GRACE_MS`] grace window. After the grace window the
///   creation time is re-read; if the process can no longer be opened (exited
///   or permissions changed) or the creation time differs, the entry is rebuilt
///   so a reused PID cannot inherit stale metadata;
/// * entry has no creation time (protected/SYSTEM target that could never be
///   opened) -> entry must be younger than `PROCESS_CACHE_TTL_MS`.
///
/// A lazily-resolved entry (hook path) is upgraded in place when a
/// full-resolution caller asks for the version-resource display name. A
/// successful creation-time re-validation refreshes `validated_at_ms` in place
/// (and keeps `at_ms` unless the display name is upgraded).
fn process_meta_cache_lookup(
    pid: u32,
    resolve_display: bool,
    now: u64,
) -> Option<Arc<ProcessMeta>> {
    let cached = {
        let guard = lock(&PROCESS_CACHE);
        guard.as_ref()?.get(&pid)?.clone()
    };
    let (identity_ok, revalidated_at) = process_identity_check(
        cached.creation_time,
        cached.validated_at_ms,
        cached.at_ms,
        now,
        || query_creation_time(pid),
    );
    if !identity_ok {
        return None;
    }
    let needs_display = resolve_display && !cached.display_resolved;
    let validated_at_ms = revalidated_at.unwrap_or(cached.validated_at_ms);
    if !needs_display && validated_at_ms == cached.validated_at_ms {
        return Some(cached);
    }
    let display_name = if needs_display {
        cached
            .exe_path
            .as_deref()
            .and_then(file_description)
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| cached.display_name.clone())
    } else {
        cached.display_name.clone()
    };
    let upgraded = Arc::new(ProcessMeta {
        display_name,
        display_resolved: cached.display_resolved || resolve_display,
        at_ms: if needs_display { now } else { cached.at_ms },
        validated_at_ms,
        ..(*cached).clone()
    });
    // Publish only if the entry we read is still the current map entry (same
    // identity/generation): never overwrite a newer or display-resolved entry
    // another caller installed while we were resolving.
    let mut guard = lock(&PROCESS_CACHE);
    match guard.as_mut() {
        Some(map) => {
            let current = map.get(&pid).cloned();
            match current {
                Some(current) if Arc::ptr_eq(&current, &cached) => {
                    map.insert(pid, upgraded.clone());
                    Some(upgraded)
                }
                Some(current) => {
                    if current.creation_time == cached.creation_time {
                        if current.display_resolved || !resolve_display {
                            return Some(current);
                        }
                        if process_entry_may_replace(&current, &upgraded) {
                            map.insert(pid, upgraded.clone());
                            return Some(upgraded);
                        }
                    }
                    // Identity changed or the current entry is better: do not
                    // overwrite; let the caller rebuild against the current entry.
                    None
                }
                None => {
                    evict_process_cache(map, now, PROCESS_CACHE_LIMIT);
                    map.insert(pid, upgraded.clone());
                    Some(upgraded)
                }
            }
        }
        None => {
            let mut map = HashMap::new();
            map.insert(pid, upgraded.clone());
            *guard = Some(map);
            Some(upgraded)
        }
    }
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
        validated_at_ms: now,
        at_ms: now,
    });

    let mut guard = lock(&PROCESS_CACHE);
    let map = guard.get_or_insert_with(HashMap::new);
    let existing = map.get(&pid).cloned();
    if let Some(existing) = existing {
        if !process_entry_may_replace(&existing, &meta) {
            let same_identity = existing.creation_time == meta.creation_time;
            if same_identity && (existing.display_resolved || !resolve_display) {
                // Prefer the newer/display-resolved cached entry.
                return Some(existing);
            }
            // Do not overwrite the current entry; return the freshly built
            // value for this call without caching it.
            return Some(meta);
        }
    }
    evict_process_cache(map, now, PROCESS_CACHE_LIMIT);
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
///   hosted Win11 CoreWindow.
///
/// Non-UWP roots use the short-lived `CORE_CACHE` (root + validated PID + TTL).
/// UWP frame-host roots are resolved fresh on every call: the frame root HWND
/// and shared `ApplicationFrameHost.exe` PID are not unique to the hosted app,
/// so re-using a frame for another app within the TTL must not serve the old
/// child. Full callers run the top-level scan (falling back to a validated
/// `UWP_CACHE` mapping when the scan is inconclusive); the hook path
/// re-validates through `lookup_uwp_target` capped at [`TARGET_CACHE_TTL_MS`]
/// (or the child scan), so an old hosted child cannot be reused past one
/// hook-target TTL after a re-host.
pub(super) fn resolve_core(root: HWND, need_display: bool, allow_top_uwp: bool) -> Option<AppCore> {
    resolve_core_inner(root, need_display, allow_top_uwp, false)
}

/// Hook-path variant of [`resolve_core`].
///
/// Resolves the same routing fields the hook callback reads (`pid`,
/// `process_name`, `monitor_device`/`monitor_height_px`, `is_elevated`,
/// `is_windows_app`, `hwnd`) but skips metadata the hook router never consumes:
/// `display_name`, `exe_path` and — for non-frame roots — the cross-process
/// `title` read. Hook results are never stored in `CORE_CACHE` (their slim
/// fields must not leak to a later lazy/full caller); `app_under_point_arc`
/// stores the resulting `Arc<AppTarget>` in `TARGET_CACHE`/`UWP_TARGET_CACHE`.
fn resolve_core_hook(root: HWND) -> Option<AppCore> {
    resolve_core_inner(root, false, false, true)
}

/// Copy of a cached non-UWP core with only the hook-relevant fields kept.
fn slim_hook_core(core: &AppCore) -> AppCore {
    AppCore {
        hwnd: core.hwnd,
        pid: core.pid,
        process_name: core.process_name.clone(),
        display_name: String::new(),
        title: String::new(),
        exe_path: None,
        is_elevated: core.is_elevated,
        is_windows_app: core.is_windows_app,
        uwp_frame_host: core.uwp_frame_host,
    }
}

fn resolve_core_inner(
    root: HWND,
    need_display: bool,
    allow_top_uwp: bool,
    hook_fast: bool,
) -> Option<AppCore> {
    let root_key = root.0 as isize;
    let now = crate::monotonic_ms();
    let root_pid = window_pid(root);
    if let Some(cached) = lock(&CORE_CACHE).as_ref() {
        if core_cache_hit(cached, root_key, root_pid, now, need_display) {
            return Some(if hook_fast {
                // A full/lazy entry from another caller can be reused for the
                // hook's routing fields; drop the strings the hook never reads.
                slim_hook_core(&cached.core)
            } else {
                cached.core.clone()
            });
        }
    }

    let root_class = class_name(root);
    if root_pid == 0 {
        return None;
    }
    let mut meta = process_meta(root_pid, need_display)?;
    let mut target_hwnd = root;
    let mut target_pid = root_pid;
    let root_is_frame = root_class.eq_ignore_ascii_case("ApplicationFrameWindow");
    let root_is_frame_host = root_is_frame || meta.process_name == "applicationframehost.exe";
    // Title is only needed for UWP frame-host matching and for non-hook callers
    // that return it in `AppTarget`; the hook path for a regular root never
    // reads it, so skip the cross-process window-text queries there.
    let mut title = if hook_fast && !root_is_frame_host {
        String::new()
    } else {
        window_title(root)
    };

    if root_is_frame_host {
        // A cached frame-host mapping is accepted only while its title still
        // matches, the mapping is fresh enough for this caller, and the hosted
        // child window is alive, visible and still owned by its recorded PID;
        // otherwise fall back to the cheap child scan. Full callers run the
        // top-level scan first and fall back to the validated mapping only when
        // the scan is inconclusive (e.g. a transient title lag), so a re-hosted
        // frame never keeps serving a destroyed child's app.
        let found = if allow_top_uwp {
            match find_uwp_core_window(root, root_pid, &title) {
                Some((child, child_pid)) => {
                    record_uwp_target(root_key, &title, child, child_pid, now);
                    Some((child, child_pid))
                }
                None => lookup_uwp_target(root_key, &title, now, UWP_CACHE_TTL_MS),
            }
        } else {
            // Hook path: a cached mapping may only be reused for one hook-target
            // TTL; older mappings are re-resolved through the cheap child scan
            // (Win10), then a throttled full top-level scan (Win11, where the
            // hosted CoreWindow is a same-title top-level window and the frame
            // has no useful child). Without the throttled full resolve, a Win11
            // frame fell back to ApplicationFrameHost forever between full
            // foreground resolution passes. The full scan is throttled and the
            // mapping is re-validated/age-capped on every reuse, preserving the
            // stale-rehost protection.
            lookup_uwp_target(root_key, &title, now, TARGET_CACHE_TTL_MS)
                .or_else(|| {
                    let found = find_core_window_child(root);
                    if let Some((child, child_pid)) = found {
                        record_uwp_target(root_key, &title, child, child_pid, now);
                    }
                    found
                })
                .or_else(|| {
                    if begin_hook_uwp_refresh(root_key, now) {
                        let found = find_uwp_core_window(root, root_pid, &title);
                        if let Some((child, child_pid)) = found {
                            record_uwp_target(root_key, &title, child, child_pid, now);
                        }
                        found
                    } else {
                        None
                    }
                })
        };
        if let Some((child, child_pid)) = found {
            if let Some(child_meta) = process_meta(child_pid, need_display) {
                target_hwnd = child;
                target_pid = child_pid;
                meta = child_meta;
                if title.trim().is_empty() {
                    title = window_title(child);
                }
            }
            // Child resolved but metadata unreadable: keep the frame host
            // (already flagged as a Windows app); the next event retries.
        }
    }
    let title = if hook_fast && !root_is_frame_host {
        String::new()
    } else {
        if title.trim().is_empty() {
            title = window_title(target_hwnd);
        }
        title.trim().to_owned()
    };

    let is_windows_app = meta.windows_app_path
        || is_builtin_windows_app_name(&meta.process_name)
        || root_is_frame
        || root_class.eq_ignore_ascii_case("Windows.UI.Core.CoreWindow");

    // Hook-path callers only read process_name/monitor/elevation/windows-app
    // from the target; skip cloning the strings the hook router never consumes.
    let (display_name, exe_path) = if hook_fast {
        (String::new(), None)
    } else {
        (meta.display_name.clone(), meta.exe_path.clone())
    };
    let core = AppCore {
        hwnd: target_hwnd.0 as isize,
        pid: target_pid,
        process_name: meta.process_name.clone(),
        display_name,
        title,
        exe_path,
        is_elevated: meta.elevated,
        is_windows_app,
        uwp_frame_host: root_is_frame_host || target_hwnd.0 as isize != root_key,
    };

    // UWP frame-host resolutions are never cached by root identity (see the
    // function doc and `AppCore::is_uwp_frame_host`); hook-fast entries are not
    // stored either because their display/title/exe fields are intentionally
    // empty. Skipping the store also keeps a previously cached non-UWP entry
    // intact for when the cursor returns to it.
    if !hook_fast && !core.is_uwp_frame_host(root_key) {
        *lock(&CORE_CACHE) = Some(CachedCore {
            root: root_key,
            root_pid,
            at_ms: now,
            core: core.clone(),
            display_resolved: meta.display_resolved,
        });
    }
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
/// Called for physical wheel events via [`app_under_point_arc`] with the
/// event's own coordinates. Our own `WHEEL_MARKER` frames and foreign injected
/// events never reach this function (`hooks::mouse_hook_proc` skips
/// target/device/modifier resolution for markers and target resolution for
/// injected events). The hook path resolves lazily: `display_name` stays the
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
///
/// The resolved target is **slim**: `display_name`, `title`, `exe_path` and
/// `monitor_friendly` are empty/`None` because the hook callback and engine
/// only consume `pid`, `process_name`, `monitor_device`, `monitor_height_px`,
/// `is_elevated` and `is_windows_app` (see `runtime/hook.rs`). Callers that
/// need full metadata use `app_under_cursor`/`app_from_hwnd`/`foreground_app`.
///
/// Non-UWP roots are stored in `TARGET_CACHE` keyed by root + monitor +
/// validated PID. UWP frame-host targets are never stored there (the root HWND
/// and shared `ApplicationFrameHost.exe` PID survive a re-host); a resolved
/// hosted child is instead stored in the stricter `UWP_TARGET_CACHE`, which
/// re-validates root/frame PID/monitor/TTL and the hosted child's
/// HWND/liveness/visibility/PID on every hit (no per-hit title read), so a
/// re-hosted frame cannot serve the old child; the fallback lookup on a miss is
/// capped at one TTL as well. Both target caches are dropped by
/// [`super::monitor::invalidate_monitor_cache`] on display changes, and a fill
/// that raced an invalidation is returned for that event but never cached.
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

    // A hit is read together with the display-cache generation, under the same
    // cache lock the invalidator holds: a pre-change entry can never be paired
    // with the post-invalidation generation. The generation is re-checked after
    // releasing the lock, so a hit that raced an invalidation is not served
    // (it falls through and re-resolves against the new topology).
    let target_hit = {
        let guard = lock(&TARGET_CACHE);
        let generation = display_cache_generation();
        guard.as_ref().and_then(|cached| {
            target_cache_hit(cached, root_key, mon_key, root_pid, now)
                .then(|| (Arc::clone(&cached.target), generation))
        })
    };
    if let Some((target, hit_generation)) = target_hit {
        if fill_generation_current(hit_generation, display_cache_generation()) {
            return Some(target);
        }
    }

    // Validated UWP frame-host target cache. Only an entry for this exact
    // frame root/PID/monitor that is still within TTL pays the child
    // `IsWindow`/`IsWindowVisible`/PID checks (no cross-process title read on
    // the hit path); everything else falls through to a full hook resolution.
    // (UWP entries live here, never in `TARGET_CACHE`.)
    let uwp_hit = {
        let guard = lock(&UWP_TARGET_CACHE);
        let generation = display_cache_generation();
        guard.as_ref().and_then(|cached| {
            if cached.root != root_key
                || cached.root_pid != root_pid
                || cached.mon != mon_key
                || now.saturating_sub(cached.at_ms) >= TARGET_CACHE_TTL_MS
            {
                return None;
            }
            let child = HWND(cached.child_hwnd as *mut c_void);
            // SAFETY: harmless handle queries; a stale child simply fails the
            // predicate below and triggers a fresh resolution.
            let child_alive = unsafe { IsWindow(Some(child)) }.as_bool();
            let child_visible = child_alive && unsafe { IsWindowVisible(child) }.as_bool();
            let live_child_pid = if child_alive { window_pid(child) } else { 0 };
            uwp_target_cache_hit(
                cached,
                root_key,
                root_pid,
                mon_key,
                now,
                child_alive,
                child_visible,
                live_child_pid,
            )
            .then(|| (Arc::clone(&cached.target), generation))
        })
    };
    if let Some((target, hit_generation)) = uwp_hit {
        if fill_generation_current(hit_generation, display_cache_generation()) {
            return Some(target);
        }
    }

    // Resolve against the current topology. The generation is re-captured
    // here: if an invalidation lands during the resolution the target (and its
    // embedded monitor metadata) may be pre-change, so it is returned for this
    // event but not cached; the next event re-resolves.
    let fill_generation = display_cache_generation();
    let core = resolve_core_hook(root)?;
    let cacheable = !core.is_uwp_frame_host(root_key);
    let mon = monitor_for_hm(hmon, false).or_else(|| monitor_for_window(root, false));
    let target = Arc::new(attach_monitor(core, mon));
    // Publish under the same cache lock the invalidator takes and re-check the
    // generation while holding it: an invalidation can then never interleave
    // between the check and the store, and one that landed during resolution
    // is rejected here, so a pre-change target is never stored.
    if cacheable {
        let mut guard = lock(&TARGET_CACHE);
        if fill_generation_current(fill_generation, display_cache_generation()) {
            *guard = Some(CachedTarget {
                root: root_key,
                mon: mon_key,
                pid: root_pid,
                at_ms: now,
                target: Arc::clone(&target),
            });
        }
    } else {
        // UWP frame-host root: cache only a resolved hosted child (never the
        // shared frame-host fallback). Fallback frames are re-resolved on every
        // event rather than risking a stale shared-host target.
        let mut guard = lock(&UWP_TARGET_CACHE);
        if fill_generation_current(fill_generation, display_cache_generation()) {
            if uwp_target_cacheable(root_key, root_pid, &target) {
                *guard = Some(CachedUwpTarget {
                    root: root_key,
                    root_pid,
                    mon: mon_key,
                    child_hwnd: target.hwnd,
                    child_pid: target.pid,
                    at_ms: now,
                    target: Arc::clone(&target),
                });
            } else {
                *guard = None;
            }
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn target_fixture_with_pid(hwnd: isize, pid: u32, process: &str) -> Arc<AppTarget> {
        Arc::new(AppTarget {
            hwnd,
            pid,
            process_name: process.to_owned(),
            display_name: process.to_owned(),
            title: "title".to_owned(),
            ..Default::default()
        })
    }

    /// Build a cached UWP hosted-child target entry for the predicate tests.
    fn uwp_target_fixture(
        root: isize,
        root_pid: u32,
        mon: isize,
        child_hwnd: isize,
        child_pid: u32,
        at_ms: u64,
    ) -> CachedUwpTarget {
        CachedUwpTarget {
            root,
            root_pid,
            mon,
            child_hwnd,
            child_pid,
            at_ms,
            target: target_fixture_with_pid(child_hwnd, child_pid, "calculatorapp.exe"),
        }
    }

    // -----------------------------------------------------------------------
    // Caches / predicates (P2-2 residual)
    // -----------------------------------------------------------------------

    /// UWP target cache hit validation: O(1) but re-checks frame root/PID,
    /// monitor, TTL and the hosted child's liveness/visibility/PID on every
    /// hit. There is deliberately no per-hit frame-title read: re-host safety
    /// relies on the hosted child changing (old child destroyed -> `IsWindow`
    /// false, hidden -> `IsWindowVisible` false, or its HWND now owned by a new
    /// PID), the short 800 ms TTL, and the hook-path mapping lookup being capped
    /// at the same TTL (so a same-title/empty-title re-host cannot keep the old
    /// child past one TTL).
    #[test]
    fn uwp_target_cache_hit_validates_root_child_identity_and_ttl() {
        let root = 0x100isize;
        let root_pid = 7u32;
        let mon = 0x300isize;
        let child_hwnd = 0x200isize;
        let child_pid = 99u32;
        let cached = uwp_target_fixture(root, root_pid, mon, child_hwnd, child_pid, 1_000);

        // Same frame root/PID/monitor, live hosted child owned by its PID.
        assert!(uwp_target_cache_hit(
            &cached, root, root_pid, mon, 1_100, true, true, child_pid
        ));
        // TTL is exclusive at 800 ms; clock skew before `at_ms` saturates.
        assert!(uwp_target_cache_hit(
            &cached, root, root_pid, mon, 1_799, true, true, child_pid
        ));
        assert!(!uwp_target_cache_hit(
            &cached, root, root_pid, mon, 1_800, true, true, child_pid
        ));
        assert!(uwp_target_cache_hit(
            &cached, root, root_pid, mon, 999, true, true, child_pid
        ));

        // Re-host scenario A: the old hosted CoreWindow was destroyed ->
        // `IsWindow` is false, so the cached target must not be served.
        assert!(!uwp_target_cache_hit(
            &cached, root, root_pid, mon, 1_100, false, false, child_pid
        ));
        // Re-host scenario A2: the old hosted CoreWindow is still alive but
        // hidden/cloaked (previous child of a re-hosted frame) -> miss.
        // The hidden child is checked before the TTL, so even a fresh entry is
        // rejected as soon as the previous app is hidden.
        assert!(!uwp_target_cache_hit(
            &cached, root, root_pid, mon, 1_100, true, false, child_pid
        ));
        // Re-host scenario B: the cached child HWND was reused by the newly
        // hosted app's process -> owning PID no longer matches -> miss.
        assert!(!uwp_target_cache_hit(
            &cached,
            root,
            root_pid,
            mon,
            1_100,
            true,
            true,
            child_pid + 1
        ));
        // Re-host scenario C: a new hosted child exists at a different HWND/PID.
        // `IsWindow`/PID are checked for the *cached* child; with the old child
        // gone it is already a miss (above), and the new target is resolved on
        // the miss path and replaces this entry.
        // Frame HWND reused by another owner, different monitor, different root.
        assert!(!uwp_target_cache_hit(
            &cached,
            root,
            root_pid + 1,
            mon,
            1_100,
            true,
            true,
            child_pid
        ));
        assert!(!uwp_target_cache_hit(
            &cached,
            root,
            root_pid,
            mon + 1,
            1_100,
            true,
            true,
            child_pid
        ));
        assert!(!uwp_target_cache_hit(
            &cached, 0x101, root_pid, mon, 1_100, true, true, child_pid
        ));
    }

    /// Store policy: only a resolved hosted child (a different HWND/PID than
    /// the shared frame host) may enter the UWP target cache; the frame-host
    /// fallback is always re-resolved. Title is not part of the cache key or
    /// validation (no per-hit cross-process title read), so untitled frames are
    /// cacheable too.
    #[test]
    fn uwp_target_cacheable_requires_resolved_hosted_child() {
        let root = 0x100isize;
        let root_pid = 7u32;
        let child = target_fixture_with_pid(0x200, 99, "calculatorapp.exe");
        assert!(uwp_target_cacheable(root, root_pid, &child));
        // The shared frame-host fallback (no hosted child resolved) is never
        // cached: its HWND/PID are the frame root's own.
        let fallback = target_fixture_with_pid(root, root_pid, "applicationframehost.exe");
        assert!(!uwp_target_cacheable(root, root_pid, &fallback));
        // A child that somehow reports the frame root's PID is not a child.
        let same_pid = target_fixture_with_pid(0x200, root_pid, "calculatorapp.exe");
        assert!(!uwp_target_cacheable(root, root_pid, &same_pid));
        // A target that is the root HWND itself is not a hosted child.
        let root_target = target_fixture_with_pid(root, 99, "calculatorapp.exe");
        assert!(!uwp_target_cacheable(root, root_pid, &root_target));
    }

    fn core_fixture(hwnd: isize, pid: u32, process: &str, uwp_frame_host: bool) -> AppCore {
        AppCore {
            hwnd,
            pid,
            process_name: process.to_owned(),
            display_name: process.to_owned(),
            title: "title".to_owned(),
            exe_path: None,
            is_elevated: false,
            is_windows_app: false,
            uwp_frame_host,
        }
    }

    /// PH-2 (restored from v2.1.2): either detection signal alone — the
    /// frame-host flag, a hosted HWND different from the root, or the
    /// ApplicationFrameHost process name — excludes a target from the
    /// root-keyed caches, so a re-hosted frame can never be served the previous
    /// hosted app. Standalone Win11 CoreWindow roots (own PID, hwnd == root)
    /// remain cacheable.
    #[test]
    fn uwp_frame_host_targets_are_never_cached_by_root() {
        let root = 0x100isize;
        // Regular app: root target, cacheable.
        let regular = core_fixture(root, 42, "chrome.exe", false);
        assert!(!regular.is_uwp_frame_host(root));
        // Hosted UWP child (Win10 child or Win11 top-level CoreWindow): the
        // target HWND differs from the frame root.
        let child = core_fixture(0x200, 43, "calculatorapp.exe", true);
        assert!(child.is_uwp_frame_host(root));
        // Frame-host fallback with no resolvable child.
        let frame_fallback = core_fixture(root, 7, "applicationframehost.exe", true);
        assert!(frame_fallback.is_uwp_frame_host(root));
        // Defence in depth: each detection signal alone excludes caching.
        let no_flag_child = core_fixture(0x200, 43, "calc.exe", false);
        assert!(no_flag_child.is_uwp_frame_host(root));
        let no_flag_host = core_fixture(root, 7, "ApplicationFrameHost.exe", false);
        assert!(no_flag_host.is_uwp_frame_host(root));
        // Profile-name casing does not weaken the process-name signal.
        let no_flag_host_mixed = core_fixture(root, 7, "applicationframehost.EXE", false);
        assert!(no_flag_host_mixed.is_uwp_frame_host(root));
        // Standalone Win11 CoreWindow root (own PID, hwnd == root, not the
        // frame-host branch): keyed by the app's own PID, stays cacheable.
        let standalone_core = core_fixture(root, 44, "calculatorapp.exe", false);
        assert!(!standalone_core.is_uwp_frame_host(root));
    }

    /// PH-2 (restored from v2.1.2): `CORE_CACHE` validates root + owning PID +
    /// 800 ms TTL, requires an upgraded display name for full callers, and
    /// refuses a UWP frame-host entry even if one were ever stored.
    #[test]
    fn core_cache_hit_validates_root_pid_ttl_and_rejects_uwp() {
        let root = 0x100isize;
        let cached = CachedCore {
            root,
            root_pid: 42,
            at_ms: 1_000,
            core: core_fixture(root, 42, "chrome.exe", false),
            display_resolved: false,
        };
        // Same root/PID within TTL (800 ms is exclusive); clock skew saturates.
        assert!(core_cache_hit(&cached, root, 42, 1_100, false));
        assert!(core_cache_hit(&cached, root, 42, 1_799, false));
        assert!(!core_cache_hit(&cached, root, 42, 1_800, false));
        assert!(core_cache_hit(&cached, root, 42, 999, false));
        // Reused HWND with a different owner PID must miss.
        assert!(!core_cache_hit(&cached, root, 43, 1_100, false));
        // Different root window must miss.
        assert!(!core_cache_hit(&cached, 0x101, 42, 1_100, false));
        // Full-resolution caller needs the display name upgraded.
        assert!(!core_cache_hit(&cached, root, 42, 1_100, true));
        let resolved = CachedCore {
            display_resolved: true,
            ..cached
        };
        assert!(core_cache_hit(&resolved, root, 42, 1_100, true));
        // A hypothetically stored UWP frame-host entry is never served, even
        // when its root/PID/TTL would otherwise match (re-hosted frame case).
        let uwp = CachedCore {
            root,
            root_pid: 42,
            at_ms: 1_000,
            core: core_fixture(0x200, 43, "calculatorapp.exe", true),
            display_resolved: true,
        };
        assert!(!core_cache_hit(&uwp, root, 42, 1_100, false));
        assert!(!core_cache_hit(&uwp, root, 42, 1_100, true));
        // A frame-host process name at the root HWND is likewise never served.
        let host = CachedCore {
            root,
            root_pid: 42,
            at_ms: 1_000,
            core: core_fixture(root, 42, "applicationframehost.exe", false),
            display_resolved: true,
        };
        assert!(!core_cache_hit(&host, root, 42, 1_100, true));
    }

    /// PH-2 (restored from v2.1.2): `TARGET_CACHE` validates root + monitor +
    /// PID + 800 ms TTL, only serves targets whose HWND is the root itself, and
    /// rejects any UWP frame-host target (hosted child or ApplicationFrameHost
    /// fallback) even if one were ever inserted.
    #[test]
    fn target_cache_hit_rejects_uwp_and_stale_identity() {
        let root = 0x100isize;
        let mon = 0x300isize;
        let cached = CachedTarget {
            root,
            mon,
            pid: 42,
            at_ms: 1_000,
            target: target_fixture_with_pid(root, 42, "chrome.exe"),
        };
        assert!(target_cache_hit(&cached, root, mon, 42, 1_100));
        assert!(target_cache_hit(&cached, root, mon, 42, 1_799));
        // TTL boundary is exclusive.
        assert!(!target_cache_hit(&cached, root, mon, 42, 1_800));
        // Clock skew before the stored timestamp saturates to fresh.
        assert!(target_cache_hit(&cached, root, mon, 42, 999));
        // Monitor switch, root switch, PID change.
        assert!(!target_cache_hit(&cached, root, 0x301, 42, 1_100));
        assert!(!target_cache_hit(&cached, 0x101, mon, 42, 1_100));
        assert!(!target_cache_hit(&cached, root, mon, 43, 1_100));
        // Even if a UWP frame-host target were ever inserted, a hit must not be
        // served: hosted child (hwnd != root) or frame-host fallback process.
        let stale_child = CachedTarget {
            root,
            mon,
            pid: 42,
            at_ms: 1_000,
            target: target_fixture_with_pid(0x200, 42, "calculatorapp.exe"),
        };
        assert!(!target_cache_hit(&stale_child, root, mon, 42, 1_100));
        let frame_host = CachedTarget {
            root,
            mon,
            pid: 42,
            at_ms: 1_000,
            target: target_fixture_with_pid(root, 42, "applicationframehost.exe"),
        };
        assert!(!target_cache_hit(&frame_host, root, mon, 42, 1_100));
    }

    /// PS-8: `invalidate_monitor_cache` bumps the display generation and drops
    /// the hook-path target caches that embed monitor identity/height;
    /// a target fill computed before the invalidation can no longer be
    /// published (its generation is superseded).
    #[test]
    fn invalidate_monitor_cache_clears_target_caches_and_bumps_generation() {
        let _serial = super::super::cache_test_lock();
        let root = 0x100isize;
        let mon = 0x300isize;
        *lock(&TARGET_CACHE) = Some(CachedTarget {
            root,
            mon,
            pid: 42,
            at_ms: 1_000,
            target: target_fixture_with_pid(root, 42, "chrome.exe"),
        });
        *lock(&UWP_TARGET_CACHE) = Some(uwp_target_fixture(root, 7, mon, 0x200, 99, 1_000));

        let before = display_cache_generation();
        super::super::invalidate_monitor_cache();
        let after = display_cache_generation();
        assert!(
            after > before,
            "invalidation must advance the cache generation"
        );
        assert!(
            lock(&TARGET_CACHE).is_none(),
            "hook targets embedding monitor height/device must be dropped"
        );
        assert!(
            lock(&UWP_TARGET_CACHE).is_none(),
            "UWP hook targets embedding monitor height/device must be dropped"
        );
        // A fill captured before the invalidation is rejected afterwards, so it
        // cannot write pre-change monitor data back into the cache; a fill
        // captured after it is accepted.
        assert!(!fill_generation_current(before, after));
        assert!(fill_generation_current(after, display_cache_generation()));
    }

    /// P2-2 residual: process creation-time validation is re-read at most once
    /// per 2 s grace window so warm hook/UI resolutions stop opening the target
    /// process on every miss, while PID reuse (changed creation time) and a
    /// vanished/unreadable process are still rejected once the grace expires.
    #[test]
    fn process_identity_grace_avoids_reopen_and_still_detects_pid_reuse() {
        const CT: u64 = 0x1234_5678;
        // Within the 2 s grace window the process must not be re-opened.
        assert!(process_validation_fresh(1_000, 1_000));
        assert!(process_validation_fresh(1_000, 2_999));
        assert!(!process_validation_fresh(1_000, 3_000));
        // Clock skew before the validation timestamp saturates to fresh.
        assert!(process_validation_fresh(1_000, 999));

        let (ok, revalidated) = process_identity_check(Some(CT), 1_000, 500, 2_999, || {
            panic!("OpenProcess must not run inside the grace window")
        });
        assert!(ok);
        assert_eq!(revalidated, None);

        // Grace boundary: exactly 2 s later the creation time is re-read once;
        // a matching value accepts the entry and reports the new timestamp.
        let (ok, revalidated) = process_identity_check(Some(CT), 1_000, 500, 3_000, || Some(CT));
        assert!(ok);
        assert_eq!(revalidated, Some(3_000));
        // Once refreshed, the entry is fresh again for another 2 s.
        assert!(process_validation_fresh(3_000, 4_999));
        assert!(!process_validation_fresh(3_000, 5_000));

        // PID reuse after the grace window (creation time changed) rejects.
        let (ok, revalidated) =
            process_identity_check(Some(CT), 1_000, 500, 3_000, || Some(CT + 1));
        assert!(!ok);
        assert_eq!(revalidated, None);
        // Process gone/unreadable after the grace window rejects (rebuild).
        let (ok, _) = process_identity_check(Some(CT), 1_000, 500, 3_000, || None);
        assert!(!ok);
        // Clock skew before validation: accept without re-opening.
        let (ok, revalidated) = process_identity_check(Some(CT), 1_000, 500, 400, || {
            panic!("skew must not re-open the process")
        });
        assert!(ok);
        assert_eq!(revalidated, None);

        // Protected process (no creation time): fixed 30 s TTL, never opens.
        let (ok, _) = process_identity_check(None, 1_000, 1_000, 30_999, || {
            panic!("no creation time -> must not open the process")
        });
        assert!(ok);
        let (ok, _) = process_identity_check(None, 1_000, 1_000, 31_000, || {
            panic!("no creation time -> must not open the process")
        });
        assert!(!ok);

        // Warm lookup sequence across 9 s: at most one re-open per grace
        // window (not one per 400 ms miss).
        let mut validated_at = 1_000u64;
        let mut opens = 0u32;
        let mut now = 1_000u64;
        while now <= 10_000 {
            let (ok, fresh) = process_identity_check(Some(CT), validated_at, 500, now, || {
                opens += 1;
                Some(CT)
            });
            assert!(ok);
            if let Some(v) = fresh {
                validated_at = v;
            }
            now += 400;
        }
        assert!(
            (3..=5).contains(&opens),
            "expected roughly one re-open per 2 s grace, got {opens}"
        );
    }

    fn process_meta_fixture(
        creation_time: Option<u64>,
        at_ms: u64,
        validated_at_ms: u64,
        display_resolved: bool,
    ) -> ProcessMeta {
        ProcessMeta {
            process_name: "app.exe".to_owned(),
            display_name: if display_resolved {
                "App Display".to_owned()
            } else {
                "App".to_owned()
            },
            display_resolved,
            exe_path: Some(r"C:\Apps\app.exe".to_owned()),
            elevated: false,
            windows_app_path: false,
            creation_time,
            validated_at_ms,
            at_ms,
        }
    }

    /// Process metadata insert precedence: a newer or display-resolved entry is
    /// never overwritten by an older/slim one for the same process identity,
    /// while a newer process generation (different `creation_time`) or a full
    /// upgrade over a slim same-timestamp entry replaces it.
    #[test]
    fn process_cache_precedence_keeps_newer_and_display_resolved_entries() {
        let slim = process_meta_fixture(Some(10), 2_000, 2_000, false);
        let full = process_meta_fixture(Some(10), 2_000, 2_000, true);
        let older = process_meta_fixture(Some(10), 1_000, 1_000, true);
        let newer_slim = process_meta_fixture(Some(10), 3_000, 3_000, false);
        let newer_validation = process_meta_fixture(Some(10), 2_000, 2_500, false);

        // A slim candidate must not downgrade a display-resolved entry.
        assert!(!process_entry_may_replace(&full, &slim));
        // An older entry must not overwrite a newer one.
        assert!(!process_entry_may_replace(&slim, &older));
        assert!(!process_entry_may_replace(&newer_slim, &full));
        // A newer validation timestamp for the same identity wins.
        assert!(!process_entry_may_replace(&newer_validation, &slim));
        // A display upgrade over a slim entry at the same timestamp may replace.
        assert!(process_entry_may_replace(&slim, &full));
        // A new process generation (PID reused) may replace an older entry.
        let new_gen = process_meta_fixture(Some(20), 3_000, 3_000, false);
        assert!(process_entry_may_replace(&full, &new_gen));
        // Equally fresh slim entries may replace each other.
        assert!(process_entry_may_replace(&slim, &slim.clone()));
    }

    /// Cache eviction drops expired entries first and then evicts the oldest
    /// entries one at a time instead of clearing the whole map.
    #[test]
    fn process_cache_eviction_drops_expired_then_oldest() {
        let mut map: HashMap<u32, Arc<ProcessMeta>> = HashMap::new();
        for (pid, at) in [(1u32, 1_000u64), (2, 2_000), (3, 3_000)] {
            map.insert(pid, Arc::new(process_meta_fixture(Some(at), at, at, false)));
        }
        // Limit 3 with now=3_100: none expired (< 30 s TTL); the oldest
        // (pid 1) is evicted to leave room rather than clearing the map.
        evict_process_cache(&mut map, 3_100, 3);
        assert_eq!(map.len(), 2, "only enough entries are evicted to fit");
        assert!(!map.contains_key(&1), "oldest entry must be evicted first");
        assert!(map.contains_key(&2) && map.contains_key(&3));

        // At now beyond the TTL, expired entries are dropped first and the
        // eviction loop leaves room without touching fresh entries.
        let mut map2: HashMap<u32, Arc<ProcessMeta>> = HashMap::new();
        map2.insert(
            1,
            Arc::new(process_meta_fixture(Some(1_000), 1_000, 1_000, false)),
        );
        map2.insert(
            2,
            Arc::new(process_meta_fixture(Some(2_000), 2_000, 2_000, false)),
        );
        map2.insert(
            3,
            Arc::new(process_meta_fixture(Some(80_000), 80_000, 80_000, false)),
        );
        evict_process_cache(&mut map2, 80_000, 2);
        assert!(!map2.contains_key(&1));
        assert!(!map2.contains_key(&2));
        assert!(map2.contains_key(&3), "fresh entry must survive eviction");
    }
}
