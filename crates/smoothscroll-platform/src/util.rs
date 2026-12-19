//! Small Win32 helpers shared by the platform submodules.

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::{Mutex, MutexGuard, Once};

use windows::Win32::Foundation::{GetLastError, ERROR_CLASS_ALREADY_EXISTS, WIN32_ERROR};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::{RegisterClassExW, SetProcessDPIAware, WNDCLASSEXW};

/// UTF-16, NUL-terminated copy of `s` (for passing as `PCWSTR`).
pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// UTF-16, NUL-terminated copy of an `OsStr` (preserves arbitrary Windows paths).
pub fn wide_os(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

/// Decode a NUL-terminated UTF-16 buffer (stops at the first NUL or end).
pub fn from_wide(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/// Human-readable message for a Win32 error code (FormatMessage-backed).
pub fn win32_error_text(code: u32) -> String {
    if code == 0 {
        return "success".to_owned();
    }
    let err: windows::core::Error = WIN32_ERROR(code).into();
    let msg = err.message();
    if msg.is_empty() {
        format!("Win32 error {code}")
    } else {
        format!("{msg} (Win32 error {code})")
    }
}

/// Message for the calling thread's last Win32 error.
pub fn last_error_text() -> String {
    // SAFETY: GetLastError has no preconditions.
    win32_error_text(unsafe { GetLastError().0 })
}

/// Best-effort process-wide per-monitor-v2 DPI awareness.
///
/// Called once, as early as possible. If the process already became DPI aware
/// (e.g. winit/eframe set it first), the calls fail harmlessly and the existing
/// awareness stays in effect.
pub fn init_dpi_awareness() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // SAFETY: plain Win32 process-configuration call; no pointers involved.
        unsafe {
            if SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2).is_err() {
                let _ = SetProcessDPIAware();
            }
        }
    });
}

/// Register a window class; a class that already exists in this process (from a
/// previous spawn in the same process) is treated as success.
pub fn register_window_class(wc: &WNDCLASSEXW) -> Result<(), String> {
    // SAFETY: `wc` is a fully initialised WNDCLASSEXW whose pointers (class
    // name, wndproc) are valid for the duration of the call.
    unsafe {
        let atom = RegisterClassExW(wc);
        if atom != 0 {
            return Ok(());
        }
        let err = GetLastError();
        if err == ERROR_CLASS_ALREADY_EXISTS {
            return Ok(());
        }
        Err(format!(
            "RegisterClassExW failed: {}",
            win32_error_text(err.0)
        ))
    }
}

/// Lock a mutex, recovering the guard if another thread panicked while holding
/// it. Used for caches that must never poison the hook/tray threads.
pub fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Current process id (wrapper kept here so submodules import one place).
pub fn current_pid() -> u32 {
    // SAFETY: no preconditions.
    unsafe { GetCurrentProcessId() }
}

/// True when `haystack` contains `needle` under ASCII case-insensitive matching
/// (no allocation; `haystack` is usually a device path / exe path).
pub fn contains_ascii_ignore_case(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.len() > h.len() {
        return false;
    }
    h.windows(n.len())
        .any(|w| w.iter().zip(n).all(|(a, b)| a.eq_ignore_ascii_case(b)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contains_ascii_ignore_case_matches_windows_paths() {
        assert!(contains_ascii_ignore_case(
            r"C:\Program Files\Google\Chrome\Application\chrome.exe",
            r"\program files\google"
        ));
        assert!(contains_ascii_ignore_case(
            r"C:\Windows\System32",
            "WINDOWS"
        ));
        assert!(contains_ascii_ignore_case(
            r"C:\Apps\WinStore.App.exe",
            ".app.EXE"
        ));
        // An empty needle matches anything (useful for optional filters).
        assert!(contains_ascii_ignore_case("anything", ""));

        assert!(!contains_ascii_ignore_case(
            r"C:\Apps\chrome.exe",
            "firefox"
        ));
        assert!(!contains_ascii_ignore_case(
            "short.exe",
            "shorter-than-the-haystack"
        ));
        assert!(!contains_ascii_ignore_case("", "x"));
    }
}
