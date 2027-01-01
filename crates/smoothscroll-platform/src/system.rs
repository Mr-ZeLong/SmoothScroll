//! System queries, autostart registry, shell integration, single-instance
//! handling, cross-process locks, process liveness and foreground activation.

use std::ffi::c_void;
use std::fs::File;
use std::os::windows::io::AsRawHandle;
use std::path::Path;
use std::time::{Duration, Instant};

use windows::core::{BOOL, PCWSTR};
#[cfg(test)]
use windows::Win32::Foundation::ERROR_ACCESS_DENIED;
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, HANDLE,
    HWND, LPARAM, WAIT_ABANDONED, WAIT_OBJECT_0, WAIT_TIMEOUT, WPARAM,
};
use windows::Win32::Globalization::{
    GetUserDefaultLocaleName, GetUserDefaultUILanguage, LCIDToLocaleName,
};
use windows::Win32::Storage::FileSystem::{
    LockFileEx, UnlockFileEx, LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY,
};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_EXPAND_SZ, REG_SZ, REG_VALUE_TYPE,
};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Threading::{
    CreateMutexW, OpenProcess, ReleaseMutex, WaitForSingleObject, PROCESS_SYNCHRONIZE,
};
use windows::Win32::System::IO::OVERLAPPED;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    AllowSetForegroundWindow, EnumWindows, GetClassNameW, PostMessageW, SetForegroundWindow,
    SetWindowPos, ShowWindow, SystemParametersInfoW, ASFW_ANY, HWND_NOTOPMOST, HWND_TOPMOST,
    SPI_GETCLIENTAREAANIMATION, SPI_GETHIGHCONTRAST, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW,
    SW_SHOW, SW_SHOWNORMAL, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
};

/// Current physical modifier state from `GetAsyncKeyState()`:
/// `(ctrl, alt, shift, win)` where `win` covers either `VK_LWIN` or `VK_RWIN`.
///
/// The mouse hook uses the same source for routing modifiers. The settings UI
/// uses this for the hotkey recorder because egui-winit 0.38.1 on Windows never
/// reports the Super/Win key in `Modifiers` (`command` maps to Ctrl, `mac_cmd`
/// is macOS-only).
pub fn current_modifier_state() -> (bool, bool, bool, bool) {
    let down = |vk: i32| {
        // SAFETY: GetAsyncKeyState takes a virtual-key code and has no preconditions.
        unsafe { (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 }
    };
    (
        down(VK_CONTROL.0 as i32),
        down(VK_MENU.0 as i32),
        down(VK_SHIFT.0 as i32),
        down(VK_LWIN.0 as i32) || down(VK_RWIN.0 as i32),
    )
}

use crate::text::{normalize_exe_path, strip_verbatim};
use crate::util::{from_wide, last_error_text, wide, wide_os, win32_error_text};
use crate::SingleInstance;

const RUN_SUBKEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_VALUE: &str = "SmoothScroll";
const WINDOW_METRICS_SUBKEY: &str = "Control Panel\\Desktop\\WindowMetrics";

// ---------------------------------------------------------------------------
// Time / date / preferences
// ---------------------------------------------------------------------------

/// Monotonic milliseconds since boot, derived from the high-resolution
/// performance counter. `GetTickCount64` only advances at the 15.6 ms system
/// timer tick, which made 160 Hz pacing/engine frames bunch into 2–3 ticks
/// with zero elapsed time; QPC gives true millisecond monotonicity.
pub fn monotonic_ms() -> u64 {
    use std::sync::OnceLock;
    static FREQ: OnceLock<i64> = OnceLock::new();
    let freq = *FREQ.get_or_init(|| {
        let mut f = 0i64;
        // SAFETY: valid out-pointer; frequency is constant for the boot.
        let _ = unsafe { QueryPerformanceFrequency(&mut f) };
        f.max(1)
    });
    let mut c = 0i64;
    // SAFETY: valid out-pointer.
    let _ = unsafe { QueryPerformanceCounter(&mut c) };
    ((c as i128 * 1000) / freq as i128).max(0) as u64
}

/// Local date as `YYYY-MM-DD`.
pub fn local_date_string() -> String {
    // SAFETY: GetLocalTime writes a SYSTEMTIME; no pointers retained.
    let st = unsafe { GetLocalTime() };
    format!("{:04}-{:02}-{:02}", st.wYear, st.wMonth, st.wDay)
}

/// User's Windows UI display language as a BCP-47 locale name (e.g. `"zh-CN"`,
/// `"en-US"`), for fresh-install UI language selection.
///
/// Primary source: `GetUserDefaultUILanguage` (the user's display/UI language,
/// falling back to the system UI language), converted with `LCIDToLocaleName`.
/// `GetUserDefaultLocaleName` (regional format) is only a fallback when the UI
/// language cannot be converted. Returns `None` when Windows reports no usable
/// locale. Callers still normalize the tag to the locales they ship (e.g.
/// `zh-CN` → `zh`, `pt-BR` → `pt-BR`); an unsupported locale falls back to the
/// caller's default.
pub fn system_ui_language() -> Option<String> {
    // Windows documents `LOCALE_NAME_MAX_LENGTH` as 85 characters including NUL.
    const LOCALE_NAME_MAX_LENGTH: usize = 85;
    fn clean(raw: &[u16]) -> Option<String> {
        let tag = from_wide(raw).trim().to_owned();
        (!tag.is_empty()).then_some(tag)
    }
    let mut buf = [0u16; LOCALE_NAME_MAX_LENGTH];
    // SAFETY: `buf` is a writable UTF-16 buffer of the documented maximum
    // locale-name length; each API NUL-terminates on success and returns 0 on
    // failure (or the required count if the buffer is too small, which the
    // length checks below reject).
    unsafe {
        let langid = GetUserDefaultUILanguage();
        if langid != 0 {
            // LANGID is the low word of MAKELCID(langid, SORT_DEFAULT); the
            // default sort order is 0, so the LCID is the LANGID itself.
            let n = LCIDToLocaleName(langid as u32, Some(&mut buf), 0);
            if n > 0 && n as usize <= buf.len() {
                if let Some(tag) = clean(&buf) {
                    return Some(tag);
                }
            }
        }
        let mut fallback = [0u16; LOCALE_NAME_MAX_LENGTH];
        let n = GetUserDefaultLocaleName(&mut fallback);
        if n > 0 && n as usize <= fallback.len() {
            return clean(&fallback);
        }
    }
    None
}

/// OS "reduce motion"/animation-disabled preference.
///
/// Primary source: `SystemParametersInfoW(SPI_GETCLIENTAREAANIMATION)`; fallback:
/// `HKCU\Control Panel\Desktop\WindowMetrics\MinAnimate == "0"`. Returns `false`
/// when neither can be read.
pub fn is_os_reduce_motion() -> bool {
    let mut animations_on = BOOL(1);
    // SAFETY: `animations_on` is a BOOL out-parameter for this SPI query.
    let res = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some(&mut animations_on as *mut BOOL as *mut c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    if res.is_ok() {
        return !animations_on.as_bool();
    }
    if let Some(v) = read_reg_string(HKEY_CURRENT_USER, WINDOW_METRICS_SUBKEY, "MinAnimate") {
        return v.trim() == "0";
    }
    false
}

/// `HIGHCONTRASTW` layout (Win32 UI Accessibility; the crate feature for that
/// module is not enabled, so the struct is declared locally). Used only as an
/// out-parameter for `SPI_GETHIGHCONTRAST`.
#[repr(C)]
struct HighContrastW {
    cb_size: u32,
    dw_flags: u32,
    lpsz_default_scheme: *mut u16,
}

/// `HCF_HIGHCONTRASTON` flag in `HIGHCONTRASTW.dwFlags`.
const HCF_HIGHCONTRASTON: u32 = 1;

/// True when Windows High Contrast mode is currently enabled
/// (`SystemParametersInfoW(SPI_GETHIGHCONTRAST, ...)` with `HCF_HIGHCONTRASTON`
/// set). Returns `false` if the query fails.
pub fn high_contrast_active() -> bool {
    let mut hc = HighContrastW {
        cb_size: std::mem::size_of::<HighContrastW>() as u32,
        dw_flags: 0,
        lpsz_default_scheme: std::ptr::null_mut(),
    };
    // SAFETY: `hc` is the documented HIGHCONTRASTW layout and sized as the
    // uiParam; SPI_GETHIGHCONTRAST only writes into the out-structure.
    let ok = unsafe {
        SystemParametersInfoW(
            SPI_GETHIGHCONTRAST,
            std::mem::size_of::<HighContrastW>() as u32,
            Some(&mut hc as *mut HighContrastW as *mut c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    }
    .is_ok();
    ok && (hc.dw_flags & HCF_HIGHCONTRASTON) != 0
}

// ---------------------------------------------------------------------------
// Registry helpers
// ---------------------------------------------------------------------------

// `ExpandEnvironmentStringsW` is not exposed by the enabled `windows` crate
// features (`Win32_System_Environment` is not enabled in this crate), so
// declare the documented kernel32 export with the same raw-dylib linking the
// `windows` crate uses. Only used to expand `REG_EXPAND_SZ` registry values
// such as the autostart `Run` entry.
#[link(name = "kernel32.dll", kind = "raw-dylib", modifiers = "+verbatim")]
unsafe extern "system" {
    #[link_name = "ExpandEnvironmentStringsW"]
    fn expand_environment_strings_w(src: *const u16, dst: *mut u16, size: u32) -> u32;
}

/// Expand `%VAR%` references in a `REG_EXPAND_SZ` string; falls back to the raw
/// string if the API fails or reports an implausible size.
fn expand_environment_strings(raw: &str) -> String {
    let src = wide(raw);
    // SAFETY: `src` is NUL-terminated; a zero-size/NULL destination query
    // returns the required character count (including the terminating NUL).
    let needed = unsafe { expand_environment_strings_w(src.as_ptr(), std::ptr::null_mut(), 0) };
    if needed == 0 || needed > 32_768 {
        return raw.to_owned();
    }
    let mut dst = vec![0u16; needed as usize];
    // SAFETY: `dst` has the API-reported size and `src` stays alive.
    let written = unsafe { expand_environment_strings_w(src.as_ptr(), dst.as_mut_ptr(), needed) };
    if written == 0 || written > needed {
        return raw.to_owned();
    }
    from_wide(&dst)
}

fn read_reg_string(root: HKEY, subkey: &str, value_name: &str) -> Option<String> {
    // SAFETY: all registry handles are closed on every path; buffers are sized
    // from the API-reported byte count and converted from UTF-16 explicitly.
    unsafe {
        let wsub = wide(subkey);
        let mut hkey = HKEY::default();
        let err = RegOpenKeyExW(root, PCWSTR(wsub.as_ptr()), None, KEY_READ, &mut hkey);
        if err != ERROR_SUCCESS {
            return None;
        }
        let wname = wide(value_name);
        let mut ty = REG_VALUE_TYPE(0);
        let mut size = 0u32;
        let mut err = RegQueryValueExW(
            hkey,
            PCWSTR(wname.as_ptr()),
            None,
            Some(&mut ty),
            None,
            Some(&mut size),
        );
        if err != ERROR_SUCCESS || size == 0 || size > 1024 * 1024 {
            let _ = RegCloseKey(hkey);
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        err = RegQueryValueExW(
            hkey,
            PCWSTR(wname.as_ptr()),
            None,
            Some(&mut ty),
            Some(buf.as_mut_ptr()),
            Some(&mut size),
        );
        let _ = RegCloseKey(hkey);
        if err != ERROR_SUCCESS || (ty != REG_SZ && ty != REG_EXPAND_SZ) {
            return None;
        }
        let chars: Vec<u16> = buf
            .as_chunks::<2>()
            .0
            .iter()
            .map(|c| u16::from_le_bytes(*c))
            .take((size as usize) / 2)
            .collect();
        let value = from_wide(&chars);
        if ty == REG_EXPAND_SZ {
            Some(expand_environment_strings(&value))
        } else {
            Some(value)
        }
    }
}

// ---------------------------------------------------------------------------
// Autostart
// ---------------------------------------------------------------------------

fn current_exe_for_registry() -> Option<String> {
    let path = std::env::current_exe().ok()?;
    // Canonicalize to normalize 8.3/short paths when possible, then strip the
    // verbatim prefix so the Run value is a plain `C:\...` path.
    let path = std::fs::canonicalize(&path).unwrap_or(path);
    Some(strip_verbatim(&path.to_string_lossy()))
}

/// True when `HKCU\...\Run\SmoothScroll` points at the current executable
/// (quoted or unquoted, case/slash/verbatim-prefix insensitive). Only the
/// executable token is compared, so existing command-line arguments on the
/// entry are preserved/ignored rather than breaking the match. `REG_EXPAND_SZ`
/// entries are expanded before comparison.
pub fn autostart_enabled() -> bool {
    let Some(entry) = read_reg_string(HKEY_CURRENT_USER, RUN_SUBKEY, RUN_VALUE) else {
        return false;
    };
    let Some(current) = current_exe_for_registry() else {
        return false;
    };
    let (token, _) = crate::text::split_command_line(&entry, Some(&current));
    normalize_exe_path(token) == normalize_exe_path(&current)
}

/// Raw `HKCU\...\Run\SmoothScroll` value, if present (used to detect stale
/// entries left behind by an older install or removed by an uninstaller).
/// `REG_EXPAND_SZ` values are environment-expanded.
pub fn autostart_entry() -> Option<String> {
    read_reg_string(HKEY_CURRENT_USER, RUN_SUBKEY, RUN_VALUE)
}

/// Enable/disable launch at login for the current executable.
///
/// Writes `"<exe>"` under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`
/// (value `SmoothScroll`) or deletes the value. Never requires elevation. When
/// an existing entry already points at the current executable, its command-line
/// arguments are preserved on rewrite.
pub fn set_autostart(enabled: bool) -> Result<(), String> {
    // SAFETY: key handle is closed on every path; data buffer is valid UTF-16
    // including the terminating NUL (REG_SZ byte count includes it).
    unsafe {
        let wsub = wide(RUN_SUBKEY);
        let mut hkey = HKEY::default();
        let err = RegOpenKeyExW(
            HKEY_CURRENT_USER,
            PCWSTR(wsub.as_ptr()),
            None,
            KEY_SET_VALUE,
            &mut hkey,
        );
        if err != ERROR_SUCCESS {
            if !enabled && err == ERROR_FILE_NOT_FOUND {
                // The Run key is absent, so the value is already not set.
                return Ok(());
            }
            return Err(format!(
                "cannot open HKCU\\{RUN_SUBKEY} for writing: {}",
                win32_error_text(err.0)
            ));
        }
        let wname = wide(RUN_VALUE);
        let result = if enabled {
            match current_exe_for_registry() {
                Some(exe) => {
                    // Preserve existing arguments when the entry already points
                    // at this executable (quoted/unquoted, REG_SZ/EXPAND_SZ).
                    let suffix = read_reg_string(HKEY_CURRENT_USER, RUN_SUBKEY, RUN_VALUE)
                        .and_then(|entry| {
                            let (token, suffix) =
                                crate::text::split_command_line(&entry, Some(&exe));
                            let same_exe = normalize_exe_path(token) == normalize_exe_path(&exe);
                            (same_exe && !suffix.trim().is_empty()).then(|| suffix.to_owned())
                        });
                    let quoted = match suffix {
                        Some(suffix) => format!("\"{exe}\"{suffix}"),
                        None => format!("\"{exe}\""),
                    };
                    let data = wide(&quoted);
                    let bytes: Vec<u8> = data.iter().flat_map(|u| u.to_le_bytes()).collect();
                    let err =
                        RegSetValueExW(hkey, PCWSTR(wname.as_ptr()), None, REG_SZ, Some(&bytes));
                    if err == ERROR_SUCCESS {
                        Ok(())
                    } else {
                        Err(format!(
                            "RegSetValueExW(Run\\{RUN_VALUE}) failed: {}",
                            win32_error_text(err.0)
                        ))
                    }
                }
                None => Err("cannot determine current executable path".to_owned()),
            }
        } else {
            let err = RegDeleteValueW(hkey, PCWSTR(wname.as_ptr()));
            if err == ERROR_SUCCESS || err == ERROR_FILE_NOT_FOUND {
                Ok(())
            } else {
                Err(format!(
                    "RegDeleteValueW(Run\\{RUN_VALUE}) failed: {}",
                    win32_error_text(err.0)
                ))
            }
        };
        let _ = RegCloseKey(hkey);
        result
    }
}

// ---------------------------------------------------------------------------
// Shell
// ---------------------------------------------------------------------------

/// Open a folder in Explorer, creating it first when missing.
pub fn open_folder(path: &Path) -> Result<(), String> {
    if !path.exists() {
        std::fs::create_dir_all(path)
            .map_err(|e| format!("cannot create folder {}: {e}", path.display()))?;
    }
    let op = wide("explore");
    let file = wide_os(path.as_os_str());
    // SAFETY: all strings are NUL-terminated and live for the call.
    let ret = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(op.as_ptr()),
            PCWSTR(file.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    let code = ret.0 as isize;
    if code > 32 {
        return Ok(());
    }
    // Fallback: `explorer.exe <path>` (some shells reject the "explore" verb on
    // UNC/odd paths, while explorer.exe handles them).
    match std::process::Command::new("explorer.exe").arg(path).spawn() {
        Ok(_) => Ok(()),
        Err(e) => Err(format!(
            "ShellExecuteW(explore) failed (code {code}: {}); explorer.exe fallback failed: {e}",
            last_error_text()
        )),
    }
}

/// Open a URL with the default browser.
pub fn open_url(url: &str) -> Result<(), String> {
    let op = wide("open");
    let file = wide(url);
    // SAFETY: all strings are NUL-terminated and live for the call.
    let ret = unsafe {
        ShellExecuteW(
            None,
            PCWSTR(op.as_ptr()),
            PCWSTR(file.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        )
    };
    let code = ret.0 as isize;
    if code > 32 {
        Ok(())
    } else {
        Err(format!(
            "ShellExecuteW(open) failed for {url}: {} (code {code})",
            last_error_text()
        ))
    }
}

// ---------------------------------------------------------------------------
// Single instance + tray-host signalling
// ---------------------------------------------------------------------------

/// Sanitized mutex name for the single-instance lock:
/// `Local\SmoothScrollNative_<sanitized name>` (empty names become `default`).
fn single_instance_mutex_name(name: &str) -> String {
    let safe: String = {
        let cleaned: String = name
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.') {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        if cleaned.is_empty() {
            "default".to_owned()
        } else {
            cleaned
        }
    };
    format!("Local\\SmoothScrollNative_{safe}")
}

/// True only for the documented "the named object already existed" status.
/// Every other `CreateMutexW` failure is reported as
/// [`SingleInstanceAcquire::Error`] and must never be treated as "another
/// instance is running".
fn is_already_running_error(code: u32) -> bool {
    code == ERROR_ALREADY_EXISTS.0
}

/// Error text for a failed `CreateMutexW` (Win32 message + code when known).
fn create_mutex_error_text(code: u32, fallback: &str) -> String {
    if code != 0 {
        format!("CreateMutexW failed: {}", win32_error_text(code))
    } else if !fallback.is_empty() {
        format!("CreateMutexW failed: {fallback}")
    } else {
        "CreateMutexW failed".to_owned()
    }
}

/// Result of [`acquire_single_instance_status`].
#[derive(Debug)]
pub enum SingleInstanceAcquire {
    /// The mutex was created/opened and is held by this process: it is the
    /// single running instance.
    Acquired(SingleInstance),
    /// The mutex already existed (`ERROR_ALREADY_EXISTS`): another instance
    /// owns the single-instance lock.
    AlreadyRunning,
    /// The mutex could not be created/opened for any reason other than
    /// "already exists" (e.g. access denied or a resource failure). The Win32
    /// error text is included. Callers must not treat this as "another
    /// instance is running".
    Error(String),
}

/// Test seam: force the `CreateMutexW` failure path so the `Error` mapping can
/// be exercised without arranging a real access-denied/name collision. Never
/// compiled into non-test builds.
#[cfg(test)]
static FORCE_SINGLE_INSTANCE_CREATE_ERROR: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Acquire the named single-instance mutex (`Local\SmoothScrollNative_<name>`,
/// sanitized) and distinguish "another instance is running" from a mutex
/// creation failure.
///
/// * `Acquired(instance)` — the mutex was created and is held by the returned
///   guard (closed on drop).
/// * `AlreadyRunning` — `CreateMutexW` succeeded but reported
///   `ERROR_ALREADY_EXISTS`; the duplicate handle was closed.
/// * `Error(text)` — `CreateMutexW` failed for any other reason (access denied,
///   resource failure, …). The caller must not assume another instance runs.
pub fn acquire_single_instance_status(name: &str) -> SingleInstanceAcquire {
    let mutex_name = wide(&single_instance_mutex_name(name));
    #[cfg(test)]
    if FORCE_SINGLE_INSTANCE_CREATE_ERROR.load(std::sync::atomic::Ordering::SeqCst) {
        return SingleInstanceAcquire::Error(create_mutex_error_text(
            ERROR_ACCESS_DENIED.0,
            "forced (test)",
        ));
    }
    // SAFETY: name is NUL-terminated; a returned handle is stored in
    // SingleInstance (closed in its Drop impl) or closed on the failure paths.
    let handle = match unsafe { CreateMutexW(None, false, PCWSTR(mutex_name.as_ptr())) } {
        Ok(handle) if !handle.0.is_null() => handle,
        Ok(_) => {
            // SAFETY: GetLastError has no preconditions.
            let code = unsafe { GetLastError() }.0;
            return SingleInstanceAcquire::Error(create_mutex_error_text(code, "returned NULL"));
        }
        Err(err) => {
            // SAFETY: GetLastError immediately after the failed call is the
            // documented way to read the Win32 error code.
            let code = unsafe { GetLastError() }.0;
            return SingleInstanceAcquire::Error(create_mutex_error_text(code, &err.message()));
        }
    };
    // SAFETY: GetLastError immediately after CreateMutexW is the documented way
    // to distinguish "created" from "opened existing".
    let last_error = unsafe { GetLastError() }.0;
    if is_already_running_error(last_error) {
        // SAFETY: close the duplicate handle we just opened.
        let _ = unsafe { CloseHandle(handle) };
        return SingleInstanceAcquire::AlreadyRunning;
    }
    SingleInstanceAcquire::Acquired(SingleInstance {
        handle: handle.0 as isize,
    })
}

/// Acquire the named single-instance mutex (`Local\SmoothScrollNative_<name>`).
///
/// Legacy wrapper: returns `Some(instance)` only for
/// [`SingleInstanceAcquire::Acquired`] and `None` for both `AlreadyRunning` and
/// `Error`. New code should use [`acquire_single_instance_status`] to tell
/// "another instance is running" apart from a mutex-creation failure.
pub fn acquire_single_instance(name: &str) -> Option<SingleInstance> {
    match acquire_single_instance_status(name) {
        SingleInstanceAcquire::Acquired(instance) => Some(instance),
        SingleInstanceAcquire::AlreadyRunning | SingleInstanceAcquire::Error(_) => None,
    }
}

/// Post `msg` with `cookie` in `wParam` to the running tray host window(s) for
/// `instance` (the same instance string passed to
/// `spawn_tray_with_cookie_and_instance`; empty = default class).
///
/// Enumerates **all** top-level windows matching the tray host class and posts
/// to each one: `FindWindowW` only returns the first match, which can be a
/// stale/hostile window while the real runtime host is another one (the
/// per-launch cookie filters out wrong recipients, so delivering to every
/// candidate is safe and ensures the legitimate host receives it).
///
/// Returns true when at least one matching window accepted the post. Posting
/// success does not mean a host accepted the message: a host only acts on it
/// when `wParam` equals the cookie it was spawned with.
struct TrayMessageSearch {
    class_name: String,
    msg: u32,
    cookie: u64,
    delivered: bool,
}

unsafe extern "system" fn post_tray_message_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    crate::util::guard_ffi(BOOL(1), || unsafe {
        // SAFETY: `lparam` is the `&mut TrayMessageSearch` from
        // `post_tray_message`, which outlives the EnumWindows call.
        let search = &mut *(lparam.0 as *mut TrayMessageSearch);
        let mut buf = [0u16; 256];
        // SAFETY: valid HWND from EnumWindows and a matching stack buffer.
        let n = GetClassNameW(hwnd, &mut buf).max(0) as usize;
        let cls = from_wide(&buf[..n.min(buf.len())]);
        if cls.eq_ignore_ascii_case(&search.class_name)
            // SAFETY: posting a thread-safe WM_APP-range message to the tray
            // window; no pointers cross the process boundary (cookie is an int).
            && PostMessageW(
                Some(hwnd),
                search.msg,
                WPARAM(search.cookie as usize),
                LPARAM(0),
            )
            .is_ok()
        {
            search.delivered = true;
        }
        BOOL(1)
    })
}

fn post_tray_message(msg: u32, cookie: u64, instance: &str) -> bool {
    let class_name = crate::classify::window_class(instance);
    let mut search = TrayMessageSearch {
        class_name,
        msg,
        cookie,
        delivered: false,
    };
    // SAFETY: callback writes only into `search`, which outlives the call.
    let _ = unsafe {
        EnumWindows(
            Some(post_tray_message_proc),
            LPARAM(&mut search as *mut TrayMessageSearch as isize),
        )
    };
    search.delivered
}

/// Ask the running tray host to quit gracefully, authenticating with `cookie`
/// and addressing `instance`. Empty `instance` = the default tray window class.
pub fn signal_runtime_quit_with_cookie_and_instance(cookie: u64, instance: &str) -> bool {
    post_tray_message(crate::TRAY_QUIT_MESSAGE, cookie, instance)
}

/// Ask the running tray host to quit gracefully, authenticating with `cookie`
/// (the value passed to `spawn_tray_with_cookie_and_instance`). Returns true when a tray
/// host window was found and the message was posted; the host ignores it if
/// the cookie does not match. Used by the on-demand UI child process when the
/// user chooses "Quit SmoothScroll".
pub fn signal_runtime_quit_with_cookie(cookie: u64) -> bool {
    signal_runtime_quit_with_cookie_and_instance(cookie, "")
}

/// Ask the already-running tray host for `instance` to show settings,
/// authenticating with `cookie`. Empty `instance` = the default tray window
/// class. Returns true when a tray host window was found and the message was
/// posted; the host ignores it if the cookie does not match.
pub fn signal_existing_instance_with_cookie_and_instance(cookie: u64, instance: &str) -> bool {
    post_tray_message(crate::TRAY_SHOW_SETTINGS_MESSAGE, cookie, instance)
}

/// Ask the already-running tray host to show settings, authenticating with
/// `cookie` (the value passed to `spawn_tray_with_cookie_and_instance`). Returns true when a
/// tray host window was found and the message was posted; the host ignores it
/// if the cookie does not match. Used by a second launch of the app.
pub fn signal_existing_instance_with_cookie(cookie: u64) -> bool {
    signal_existing_instance_with_cookie_and_instance(cookie, "")
}

impl Drop for SingleInstance {
    fn drop(&mut self) {
        if self.handle != 0 {
            // SAFETY: handle was created by CreateMutexW in acquire_single_instance.
            let _ = unsafe { CloseHandle(HANDLE(self.handle as *mut c_void)) };
            self.handle = 0;
        }
    }
}

// ---------------------------------------------------------------------------
// Cross-process named mutex
// ---------------------------------------------------------------------------

/// Result of [`acquire_named_mutex`].
#[derive(Debug)]
pub enum NamedMutexLock {
    /// Mutex ownership was acquired. The lock is held until the [`NamedMutex`]
    /// guard is dropped.
    Acquired(NamedMutex),
    /// The named mutex could not be created/opened (`CreateMutexW` failed), or
    /// the wait failed with an unexpected status. The handle (when one was
    /// opened) was closed; callers may fall back to another lock mechanism.
    Unavailable,
    /// The mutex exists but was not acquired within the caller's timeout. The
    /// handle was closed; do not bypass the held lock with a different lock the
    /// holder does not own.
    TimedOut,
}

/// RAII ownership guard for a named Win32 mutex from [`acquire_named_mutex`].
///
/// Dropping the guard calls `ReleaseMutex` and then `CloseHandle`. Win32 mutex
/// ownership is thread-affine: **drop this guard on the thread that acquired
/// it** (the guard holds the raw `HANDLE`, so it is `!Send` and safe code
/// cannot move it to another thread).
#[derive(Debug)]
pub struct NamedMutex {
    handle: HANDLE,
}

impl Drop for NamedMutex {
    fn drop(&mut self) {
        // SAFETY: `handle` was returned by `CreateMutexW` and is owned by this
        // guard; `ReleaseMutex` runs on the acquiring thread (documented
        // contract) and `CloseHandle` then drops our reference to the mutex
        // object. Both are best-effort: a failing release (e.g. wrong thread)
        // must not abort unwinding, and closing still releases the handle.
        unsafe {
            let _ = ReleaseMutex(self.handle);
            let _ = CloseHandle(self.handle);
        }
    }
}

/// Acquire the named Win32 mutex `name` within `timeout_ms` milliseconds.
///
/// `name` is passed verbatim to `CreateMutexW` (e.g.
/// `Local\SmoothScrollSettings_<hash>`; the caller owns any namespace prefix).
/// A fresh handle is opened and waited on per call:
/// * `WAIT_OBJECT_0` / `WAIT_ABANDONED` → [`NamedMutexLock::Acquired`] (an
///   abandoned mutex means the previous owner died without releasing it; the
///   caller now owns it).
/// * `WAIT_TIMEOUT` → [`NamedMutexLock::TimedOut`] (handle closed).
/// * `CreateMutexW` failure, or any other wait result → handle closed (when
///   open) and [`NamedMutexLock::Unavailable`].
///
/// Drop the returned [`NamedMutex`] on the acquiring thread.
pub fn acquire_named_mutex(name: &str, timeout_ms: u32) -> NamedMutexLock {
    let wide_name = wide(name);
    // SAFETY: `wide_name` is NUL-terminated UTF-16 and outlives the call; the
    // returned handle is owned by the guard or closed on every failure path.
    let Ok(handle) = (unsafe { CreateMutexW(None, false, PCWSTR(wide_name.as_ptr())) }) else {
        return NamedMutexLock::Unavailable;
    };
    // SAFETY: `handle` is a valid mutex handle from `CreateMutexW`; the timeout
    // is a plain millisecond count.
    let wait = unsafe { WaitForSingleObject(handle, timeout_ms) };
    if wait == WAIT_OBJECT_0 || wait == WAIT_ABANDONED {
        return NamedMutexLock::Acquired(NamedMutex { handle });
    }
    // Ownership was not acquired: close the handle we opened. On `WAIT_TIMEOUT`
    // another thread still owns the mutex; on any other status the wait failed
    // and the lock is unusable.
    // SAFETY: `handle` is valid and was not stored in a guard.
    let _ = unsafe { CloseHandle(handle) };
    if wait == WAIT_TIMEOUT {
        NamedMutexLock::TimedOut
    } else {
        NamedMutexLock::Unavailable
    }
}

// ---------------------------------------------------------------------------
// Cross-process exclusive sentinel file lock
// ---------------------------------------------------------------------------

/// Exclusive 1-byte range lock at offset 0 of a sentinel file, from
/// [`acquire_file_lock`].
///
/// Dropping the guard calls `UnlockFileEx` and closes the file handle. The
/// sentinel file is **never deleted**, so every waiter locks the same file and
/// waiters cannot end up locking separate unlinked files.
#[derive(Debug)]
pub struct FileLock {
    file: File,
}

impl Drop for FileLock {
    fn drop(&mut self) {
        unlock_file(&self.file);
        // `self.file` closes right after this returns.
    }
}

/// How long [`acquire_file_lock`] sleeps between non-blocking lock attempts.
const FILE_LOCK_RETRY: Duration = Duration::from_millis(10);

/// Acquire an exclusive 1-byte lock at offset 0 on `path`, retrying every
/// ~10 ms until `timeout` expires.
///
/// Missing parent directories are created (when `path` has a non-empty parent)
/// and the file is opened read/write/create, so it is a stable sentinel that is
/// never truncated or deleted. Returns `None` if the file cannot be opened or
/// the lock is still held when `timeout` elapses; on success the returned
/// [`FileLock`] releases the byte range and closes the handle on drop.
pub fn acquire_file_lock(path: &Path, timeout: Duration) -> Option<FileLock> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            // Best-effort: if creation fails, opening the file below fails and
            // we return `None`.
            let _ = std::fs::create_dir_all(parent);
        }
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)
        .ok()?;
    let deadline = Instant::now().checked_add(timeout);
    loop {
        if try_lock_file(&file) {
            return Some(FileLock { file });
        }
        let expired = match deadline {
            Some(deadline) => Instant::now() >= deadline,
            // `timeout` is too large to represent as an `Instant`: wait
            // indefinitely instead of panicking on overflow.
            None => false,
        };
        if expired {
            return None;
        }
        std::thread::sleep(FILE_LOCK_RETRY);
    }
}

/// Non-blocking exclusive lock attempt on the first byte of `file`.
fn try_lock_file(file: &File) -> bool {
    // Zeroed `OVERLAPPED` = synchronous call, byte range at offset 0, no event.
    let mut overlapped = OVERLAPPED::default();
    // `LOCKFILE_FAIL_IMMEDIATELY` makes the call non-blocking; the caller's
    // retry loop supplies the bounded wait.
    let flags = LOCKFILE_EXCLUSIVE_LOCK | LOCKFILE_FAIL_IMMEDIATELY;
    // SAFETY: `file` is open read/write (valid handle for the call);
    // `overlapped` is a zeroed synchronous `OVERLAPPED` on the stack that
    // outlives the call; the range is one byte at offset 0.
    unsafe {
        LockFileEx(
            HANDLE(file.as_raw_handle()),
            flags,
            None,
            1,
            0,
            &mut overlapped,
        )
        .is_ok()
    }
}

/// Release the one-byte lock taken by [`try_lock_file`].
fn unlock_file(file: &File) {
    let mut overlapped = OVERLAPPED::default();
    // SAFETY: `file` is the handle that successfully locked the first byte;
    // `overlapped` describes the same one-byte range at offset 0 and outlives
    // the call.
    unsafe {
        let _ = UnlockFileEx(HANDLE(file.as_raw_handle()), None, 1, 0, &mut overlapped);
    }
}

// ---------------------------------------------------------------------------
// Process liveness
// ---------------------------------------------------------------------------

/// True while the process `pid` is still running.
///
/// Opens the process with `SYNCHRONIZE` (`OpenProcess`) and queries it with a
/// zero-timeout wait: `WAIT_TIMEOUT` means the process object is not signalled
/// yet (still alive), while `WAIT_OBJECT_0` or an `OpenProcess` failure means
/// the process has exited and is not a live target. Returns `false` for
/// `pid == 0` (System Idle Process, which cannot be opened) and for any PID
/// that cannot be opened (including access-denied for protected processes).
pub fn process_alive(pid: u32) -> bool {
    // SAFETY: access flag and PID are plain values; a returned handle is owned
    // by this function, closed on every path, and only queried with a
    // zero-timeout wait.
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) else {
            return false;
        };
        let wait = WaitForSingleObject(handle, 0);
        let _ = CloseHandle(handle);
        wait == WAIT_TIMEOUT
    }
}

// ---------------------------------------------------------------------------
// Foreground activation
// ---------------------------------------------------------------------------

/// Allow any process to bring its window to the foreground on behalf of this
/// process (`AllowSetForegroundWindow(ASFW_ANY)`).
///
/// Best-effort: failures (e.g. a restricted token) are ignored. Used by the
/// tray runtime before spawning/signalling the UI child so the child can call
/// [`activate_raw_window`] despite the Windows foreground lock.
pub fn allow_any_foreground() {
    // SAFETY: `ASFW_ANY` is a documented sentinel value; no pointers or handles
    // are involved.
    let _ = unsafe { AllowSetForegroundWindow(ASFW_ANY) };
}

/// Bring a raw window handle to the foreground and set its topmost state.
///
/// Ports the UI's previous native activation: `ShowWindow(SW_SHOW)`, then
/// `SetWindowPos` with `HWND_TOPMOST`/`HWND_NOTOPMOST` and
/// `SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW`, then `SetForegroundWindow`.
/// Every call is best-effort (errors are ignored); `hwnd == 0` is a no-op.
/// `hwnd` should be a live window handle owned by the calling process; stale
/// or foreign handles fail harmlessly.
pub fn activate_raw_window(hwnd: isize, topmost: bool) {
    if hwnd == 0 {
        return;
    }
    let hwnd = HWND(hwnd as *mut c_void);
    let insert_after = if topmost {
        HWND_TOPMOST
    } else {
        HWND_NOTOPMOST
    };
    // SAFETY: Win32 validates window handles and these calls fail harmlessly
    // for stale/foreign handles; no pointers cross the boundary and the return
    // values are intentionally ignored.
    unsafe {
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetWindowPos(
            hwnd,
            Some(insert_after),
            0,
            0,
            0,
            0,
            SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
        );
        let _ = SetForegroundWindow(hwnd);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::{SystemTime, UNIX_EPOCH};

    /// Process-unique suffix so repeated/parallel test runs never collide on
    /// Win32 object names or on-disk lock files.
    fn unique_suffix(tag: &str) -> String {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        format!("{tag}-{}-{n}-{nanos}", std::process::id())
    }

    fn unique_mutex_name(tag: &str) -> String {
        format!("Local\\SmoothScrollPlatformTest_{}", unique_suffix(tag))
    }

    fn unique_lock_dir(tag: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!("smoothscroll-platform-test-{}", unique_suffix(tag)))
    }

    #[test]
    fn named_mutex_acquires_times_out_and_releases() {
        let name = unique_mutex_name("named");
        let guard = match acquire_named_mutex(&name, 1000) {
            NamedMutexLock::Acquired(guard) => guard,
            other => panic!("first acquire should succeed, got {other:?}"),
        };

        // While the main thread owns the mutex, a second thread's bounded wait
        // must time out instead of acquiring it.
        let probe_name = name.clone();
        let started = Instant::now();
        let timed_out = std::thread::spawn(move || {
            matches!(
                acquire_named_mutex(&probe_name, 100),
                NamedMutexLock::TimedOut
            )
        })
        .join()
        .expect("probe thread must not panic");
        assert!(
            timed_out,
            "second thread must time out while the mutex is held"
        );
        assert!(
            started.elapsed() >= Duration::from_millis(80),
            "bounded wait must actually wait for its timeout"
        );

        // `Drop` calls ReleaseMutex/CloseHandle: the mutex must be immediately
        // reacquirable on this thread.
        drop(guard);
        let reacquired = acquire_named_mutex(&name, 1000);
        assert!(
            matches!(reacquired, NamedMutexLock::Acquired(_)),
            "mutex must be reacquirable after the RAII guard drops"
        );
    }

    #[test]
    fn file_lock_creates_parents_contends_and_times_out() {
        let dir = unique_lock_dir("file");
        let lock_path = dir.join("nested").join("settings.lock");
        let held =
            acquire_file_lock(&lock_path, Duration::from_millis(500)).expect("first file lock");
        assert!(
            lock_path.is_file(),
            "sentinel lock file must be created (parents included)"
        );
        assert!(
            lock_path.parent().expect("lock parent").is_dir(),
            "missing parent directories must be created"
        );

        // While `held` is alive, a second thread's bounded retries must time
        // out (`None`) rather than steal the exclusive byte-range lock.
        let probe_path = lock_path.clone();
        let started = Instant::now();
        let contended =
            std::thread::spawn(move || acquire_file_lock(&probe_path, Duration::from_millis(120)))
                .join()
                .expect("probe thread must not panic");
        assert!(
            contended.is_none(),
            "second thread must not acquire the lock while it is held"
        );
        assert!(
            started.elapsed() >= Duration::from_millis(80),
            "retry loop must wait until the deadline before giving up"
        );

        // RAII drop unlocks the range and closes the handle, but never deletes
        // the sentinel: the same path must be immediately re-lockable.
        drop(held);
        assert!(
            lock_path.is_file(),
            "sentinel lock file must never be deleted"
        );
        let again = acquire_file_lock(&lock_path, Duration::from_millis(500));
        assert!(
            again.is_some(),
            "lock must be reacquirable after the RAII guard drops"
        );
        drop(again);
        assert!(
            lock_path.is_file(),
            "sentinel lock file must still exist after final release"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn process_alive_reports_self_and_rejects_absent_pids() {
        assert!(
            process_alive(std::process::id()),
            "current process must be reported alive"
        );
        assert!(!process_alive(0), "pid 0 is not an openable process");
        assert!(
            !process_alive(u32::MAX),
            "an absent pid must not be reported alive"
        );
    }

    #[test]
    fn system_ui_language_reports_a_bcp47_tag() {
        let tag = system_ui_language().expect("Windows must report a user/system UI locale");
        assert!(!tag.is_empty(), "locale tag must not be empty");
        assert!(tag.len() <= 84, "locale tag too long: {tag:?}");
        assert!(tag.is_ascii(), "BCP-47 tag must be ASCII: {tag:?}");
        assert!(
            !tag.chars().any(|c| c.is_whitespace() || c.is_control()),
            "locale tag must not contain whitespace/control characters: {tag:?}"
        );
        let mut parts = tag.split('-');
        let language = parts.next().expect("language subtag");
        assert!(
            (2..=3).contains(&language.len()) && language.chars().all(|c| c.is_ascii_alphabetic()),
            "invalid language subtag in {tag:?}"
        );
        for part in parts {
            assert!(
                !part.is_empty() && part.chars().all(|c| c.is_ascii_alphanumeric()),
                "invalid subtag in {tag:?}"
            );
        }
        // The hook's language is a display language (e.g. zh-CN on Chinese
        // Windows); sanity-check that the user-locale fallback API also yields
        // a non-empty tag with a primary language subtag.
        let mut fallback = [0u16; 85];
        // SAFETY: valid writable buffer of LOCALE_NAME_MAX_LENGTH.
        let n = unsafe { GetUserDefaultLocaleName(&mut fallback) };
        if n > 0 {
            let user_locale = from_wide(&fallback);
            let primary = |s: &str| {
                s.split(['-', '_'])
                    .next()
                    .unwrap_or_default()
                    .to_ascii_lowercase()
            };
            assert!(
                !user_locale.is_empty(),
                "GetUserDefaultLocaleName returned an empty tag"
            );
            assert!(
                !primary(&tag).is_empty() && !primary(&user_locale).is_empty(),
                "locale tags must have a primary language: ui={tag:?} user={user_locale:?}"
            );
        }
    }

    #[test]
    fn high_contrast_active_query_is_safe() {
        // Environment-dependent value; the query must succeed/return a bool
        // without panicking or touching the registry fallback.
        let _ = high_contrast_active();
    }

    #[test]
    fn foreground_activation_helpers_are_best_effort() {
        // Best-effort by contract: these must never panic, even without
        // foreground rights or with a null HWND; return values are ignored.
        allow_any_foreground();
        activate_raw_window(0, true);
        activate_raw_window(0, false);
    }

    #[test]
    fn single_instance_status_distinguishes_acquired_already_running_and_error() {
        let name = format!("SmoothScrollPlatformTest_{}", unique_suffix("single"));

        // Mapping helpers: only ERROR_ALREADY_EXISTS means "another instance";
        // other CreateMutexW errors must not be reported as already running.
        assert!(is_already_running_error(ERROR_ALREADY_EXISTS.0));
        assert!(!is_already_running_error(ERROR_ACCESS_DENIED.0));
        assert!(!is_already_running_error(0));
        assert_eq!(
            create_mutex_error_text(0, "fallback"),
            "CreateMutexW failed: fallback"
        );
        assert!(create_mutex_error_text(ERROR_ACCESS_DENIED.0, "").contains("Win32 error 5"));

        // Fresh name -> Acquired (guard held).
        let guard = match acquire_single_instance_status(&name) {
            SingleInstanceAcquire::Acquired(guard) => guard,
            other => panic!("first acquire must be Acquired, got {other:?}"),
        };
        // While held: status reports AlreadyRunning and the legacy wrapper None.
        let second = acquire_single_instance_status(&name);
        assert!(
            matches!(second, SingleInstanceAcquire::AlreadyRunning),
            "second acquire while held must be AlreadyRunning, got {second:?}"
        );
        assert!(
            acquire_single_instance(&name).is_none(),
            "legacy wrapper maps AlreadyRunning to None"
        );
        drop(guard);

        // Released -> Acquired again via both APIs.
        let guard = match acquire_single_instance_status(&name) {
            SingleInstanceAcquire::Acquired(guard) => guard,
            other => panic!("acquire after release must be Acquired, got {other:?}"),
        };
        assert!(
            acquire_single_instance(&name).is_none(),
            "legacy wrapper returns None while held"
        );
        drop(guard);
        let legacy =
            acquire_single_instance(&name).expect("legacy wrapper returns Some after release");
        drop(legacy);

        // Forced CreateMutexW failure -> Error with Win32 text (never
        // AlreadyRunning); the legacy wrapper maps Error to None.
        struct ResetErrorFlag;
        impl Drop for ResetErrorFlag {
            fn drop(&mut self) {
                FORCE_SINGLE_INSTANCE_CREATE_ERROR
                    .store(false, std::sync::atomic::Ordering::SeqCst);
            }
        }
        let _reset = ResetErrorFlag;
        FORCE_SINGLE_INSTANCE_CREATE_ERROR.store(true, std::sync::atomic::Ordering::SeqCst);
        let failed = acquire_single_instance_status(&name);
        let legacy_on_error = acquire_single_instance(&name);
        FORCE_SINGLE_INSTANCE_CREATE_ERROR.store(false, std::sync::atomic::Ordering::SeqCst);
        match failed {
            SingleInstanceAcquire::Error(msg) => {
                assert!(
                    msg.contains("CreateMutexW failed"),
                    "unexpected error text: {msg}"
                );
                assert!(
                    msg.contains("Win32 error 5"),
                    "error text must include the Win32 error code: {msg}"
                );
            }
            other => panic!("forced CreateMutexW failure must be Error, got {other:?}"),
        }
        assert!(
            legacy_on_error.is_none(),
            "legacy wrapper maps Error to None"
        );
    }

    /// `post_tray_message` enumerates every window with the tray host class
    /// (not only `FindWindowW`'s first match): both hosts receive the post and
    /// the per-launch cookie filters the recipient that acts on it.
    #[test]
    fn post_tray_message_delivers_to_all_matching_tray_hosts() {
        let instance = format!(
            "enum{:x}{:x}",
            std::process::id(),
            crate::classify::random_icon_id()
        );
        let cookie_a: u64 = 0x5343_0000_0000_0000 ^ ((std::process::id() as u64) << 8) ^ 0xA1A1;
        let cookie_b: u64 = 0x5343_0000_0000_0000 ^ ((std::process::id() as u64) << 8) ^ 0xB2B2;
        let (host_a, rx_a) = crate::spawn_tray_with_cookie_and_instance(
            vec![0u8; 32 * 32 * 4],
            32,
            "enum host A",
            cookie_a,
            &instance,
        )
        .expect("first tray host must start");
        let (host_b, rx_b) = crate::spawn_tray_with_cookie_and_instance(
            vec![0u8; 32 * 32 * 4],
            32,
            "enum host B",
            cookie_b,
            &instance,
        )
        .expect("second tray host must start");
        // Drain any startup events.
        while rx_a.try_recv().is_ok() {}
        while rx_b.try_recv().is_ok() {}

        assert!(
            signal_existing_instance_with_cookie_and_instance(cookie_a, &instance),
            "post must reach at least the matching class host"
        );
        match rx_a.recv_timeout(Duration::from_secs(2)) {
            Ok(crate::TrayEvent::OpenSettings) => {}
            other => panic!("host A must receive its cookie-gated post, got {other:?}"),
        }
        assert!(
            rx_b.recv_timeout(Duration::from_millis(120)).is_err(),
            "host B must ignore host A's cookie"
        );
        assert!(signal_existing_instance_with_cookie_and_instance(
            cookie_b, &instance
        ));
        match rx_b.recv_timeout(Duration::from_secs(2)) {
            Ok(crate::TrayEvent::OpenSettings) => {}
            other => panic!("host B must receive its cookie-gated post, got {other:?}"),
        }

        host_a.stop();
        host_b.stop();
    }
}
