//! System queries, autostart registry, shell integration and single-instance
//! handling.

use std::ffi::c_void;
use std::path::Path;

use windows::core::{BOOL, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, HANDLE,
    LPARAM, WPARAM,
};
use windows::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_READ, KEY_SET_VALUE, REG_SZ, REG_VALUE_TYPE,
};
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::{
    FindWindowW, PostMessageW, SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION, SW_SHOWNORMAL,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
};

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

// ---------------------------------------------------------------------------
// Registry helpers
// ---------------------------------------------------------------------------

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
        if err != ERROR_SUCCESS || ty != REG_SZ {
            return None;
        }
        let chars: Vec<u16> = buf
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .take((size as usize) / 2)
            .collect();
        Some(from_wide(&chars))
    }
}

// ---------------------------------------------------------------------------
// Autostart
// ---------------------------------------------------------------------------

fn strip_verbatim(path: &str) -> String {
    path.strip_prefix("\\\\?\\").unwrap_or(path).to_owned()
}

fn normalize_exe_path(raw: &str) -> String {
    let trimmed = raw.trim().trim_matches('"').trim();
    strip_verbatim(trimmed)
        .replace('/', "\\")
        .to_ascii_lowercase()
}

fn current_exe_for_registry() -> Option<String> {
    let path = std::env::current_exe().ok()?;
    // Canonicalize to normalize 8.3/short paths when possible, then strip the
    // verbatim prefix so the Run value is a plain `C:\...` path.
    let path = std::fs::canonicalize(&path).unwrap_or(path);
    Some(strip_verbatim(&path.to_string_lossy()))
}

/// True when `HKCU\...\Run\SmoothScroll` points at the current executable
/// (quoted or unquoted, case/slash/verbatim-prefix insensitive).
pub fn autostart_enabled() -> bool {
    let Some(entry) = read_reg_string(HKEY_CURRENT_USER, RUN_SUBKEY, RUN_VALUE) else {
        return false;
    };
    let Some(current) = current_exe_for_registry() else {
        return false;
    };
    normalize_exe_path(&entry) == normalize_exe_path(&current)
}

/// Raw `HKCU\...\Run\SmoothScroll` value, if present (used to detect stale
/// entries left behind by an older install or removed by an uninstaller).
pub fn autostart_entry() -> Option<String> {
    read_reg_string(HKEY_CURRENT_USER, RUN_SUBKEY, RUN_VALUE)
}

/// Enable/disable launch at login for the current executable.
///
/// Writes `"<exe>"` under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`
/// (value `SmoothScroll`) or deletes the value. Never requires elevation.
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
            return Err(format!(
                "cannot open HKCU\\{RUN_SUBKEY} for writing: {}",
                win32_error_text(err.0)
            ));
        }
        let wname = wide(RUN_VALUE);
        let result = if enabled {
            match current_exe_for_registry() {
                Some(exe) => {
                    let quoted = format!("\"{exe}\"");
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

/// Acquire the named single-instance mutex (`Local\SmoothScrollNative_<name>`).
/// Returns `None` when another process already owns it.
pub fn acquire_single_instance(name: &str) -> Option<SingleInstance> {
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
    let mutex_name = wide(&format!("Local\\SmoothScrollNative_{safe}"));
    // SAFETY: name is NUL-terminated; the returned handle is stored in
    // SingleInstance and closed in its Drop impl.
    let handle = unsafe { CreateMutexW(None, false, PCWSTR(mutex_name.as_ptr())) }.ok()?;
    // SAFETY: GetLastError immediately after CreateMutexW is the documented way
    // to distinguish "created" from "opened existing".
    let already_exists = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    if already_exists {
        // SAFETY: close the duplicate handle we just opened.
        let _ = unsafe { CloseHandle(handle) };
        return None;
    }
    Some(SingleInstance {
        handle: handle.0 as isize,
    })
}

/// Post `msg` with `cookie` in `wParam` to the running tray host window for
/// `instance` (the same instance string passed to
/// `spawn_tray_with_cookie_and_instance`; empty = default class).
///
/// Returns true when the hidden tray host window was found and `PostMessageW`
/// succeeded. Posting success does not mean the host accepted the message: it
/// only acts on it when `wParam` equals the cookie it was spawned with
/// (`spawn_tray_with_cookie`), so a wrong cookie is delivered and ignored.
fn post_tray_message(msg: u32, cookie: u64, instance: &str) -> bool {
    let class_name = crate::tray::window_class(instance);
    let class = wide(&class_name);
    // SAFETY: FindWindowW returns a borrowed window handle or null; no
    // allocation or ownership is transferred.
    let found = unsafe { FindWindowW(PCWSTR(class.as_ptr()), PCWSTR::null()) };
    let Ok(hwnd) = found else {
        return false;
    };
    if hwnd.0.is_null() {
        return false;
    }
    // SAFETY: posting a thread-safe WM_APP-range message to the tray window;
    // no pointers cross the process boundary (the cookie is a plain integer).
    unsafe { PostMessageW(Some(hwnd), msg, WPARAM(cookie as usize), LPARAM(0)).is_ok() }
}

/// Ask the running tray host to quit gracefully, authenticating with `cookie`
/// and addressing `instance`. Empty `instance` = the default tray window class.
pub fn signal_runtime_quit_with_cookie_and_instance(cookie: u64, instance: &str) -> bool {
    post_tray_message(crate::TRAY_QUIT_MESSAGE, cookie, instance)
}

/// Ask the running tray host to quit gracefully, authenticating with `cookie`
/// (the value passed to `spawn_tray_with_cookie`). Returns true when a tray
/// host window was found and the message was posted; the host ignores it if
/// the cookie does not match. Used by the on-demand UI child process when the
/// user chooses "Quit SmoothScroll".
pub fn signal_runtime_quit_with_cookie(cookie: u64) -> bool {
    signal_runtime_quit_with_cookie_and_instance(cookie, "")
}

/// Ask the running tray host to quit gracefully. Legacy cookie-0 wrapper; only
/// works against a tray host spawned with `spawn_tray` (cookie 0).
pub fn signal_runtime_quit() -> bool {
    signal_runtime_quit_with_cookie(0)
}

/// Ask the already-running tray host for `instance` to show settings,
/// authenticating with `cookie`. Empty `instance` = the default tray window
/// class. Returns true when a tray host window was found and the message was
/// posted; the host ignores it if the cookie does not match.
pub fn signal_existing_instance_with_cookie_and_instance(cookie: u64, instance: &str) -> bool {
    post_tray_message(crate::TRAY_SHOW_SETTINGS_MESSAGE, cookie, instance)
}

/// Ask the already-running tray host to show settings, authenticating with
/// `cookie` (the value passed to `spawn_tray_with_cookie`). Returns true when a
/// tray host window was found and the message was posted; the host ignores it
/// if the cookie does not match. Used by a second launch of the app.
pub fn signal_existing_instance_with_cookie(cookie: u64) -> bool {
    signal_existing_instance_with_cookie_and_instance(cookie, "")
}

/// Ask the already-running tray host to show settings. Legacy cookie-0 wrapper;
/// only works against a tray host spawned with `spawn_tray` (cookie 0).
pub fn signal_existing_instance() -> bool {
    signal_existing_instance_with_cookie(0)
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
