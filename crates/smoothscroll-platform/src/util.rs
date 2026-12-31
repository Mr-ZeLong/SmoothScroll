//! Small Win32 helpers shared by the platform submodules.

use std::ffi::{c_void, OsStr};
use std::os::windows::ffi::OsStrExt;
use std::sync::{Mutex, MutexGuard, Once};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_CLASS_ALREADY_EXISTS, HANDLE, WAIT_OBJECT_0, WIN32_ERROR,
};
use windows::Win32::System::Threading::{
    CreateEventW, GetCurrentProcessId, SetEvent, WaitForSingleObject,
};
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

/// Manual-reset stop signal shared by a hidden host handle (tray/hotkey/hook)
/// and its thread.
///
/// The owning handle and the host thread share one `Arc<StopEvent>`. `signal`
/// sets the event; host message loops treat it as the only authoritative stop
/// condition, so queued `WM_QUIT` messages — including a forged
/// `PostThreadMessage(thread_id, WM_QUIT)` or `PostMessage(hwnd, WM_QUIT)` —
/// can never terminate a host.
pub(crate) struct StopEvent {
    raw: isize,
}

// SAFETY: the only state is a Win32 manual-reset event handle; all access goes
// through thread-safe Win32 calls (`SetEvent`/`WaitForSingleObject`), and the
// handle is closed only when the last `Arc` is dropped.
unsafe impl Send for StopEvent {}
unsafe impl Sync for StopEvent {}

impl StopEvent {
    pub(crate) fn new() -> Result<Self, String> {
        // SAFETY: unnamed manual-reset, initially non-signalled event; owned
        // and closed exactly once in `Drop`.
        let event = unsafe { CreateEventW(None, true, false, PCWSTR::null()) }
            .map_err(|e| format!("CreateEventW(stop) failed: {}", e.message()))?;
        if event.0.is_null() {
            return Err("CreateEventW(stop) returned NULL".to_owned());
        }
        Ok(Self {
            raw: event.0 as isize,
        })
    }

    /// Placeholder for a host that could not be started; never shared with a
    /// live thread. Treated as already signalled so a stray `stop` is a no-op.
    pub(crate) fn unavailable() -> Self {
        Self { raw: 0 }
    }

    pub(crate) fn handle(&self) -> HANDLE {
        HANDLE(self.raw as *mut c_void)
    }

    /// Signal the stop event; idempotent and safe from any thread.
    pub(crate) fn signal(&self) {
        if self.raw != 0 {
            // SAFETY: valid event handle owned by this value until Drop.
            unsafe {
                let _ = SetEvent(self.handle());
            }
        }
    }

    /// True once `signal` was called (non-blocking poll).
    pub(crate) fn is_signaled(&self) -> bool {
        if self.raw == 0 {
            return true;
        }
        // SAFETY: valid event handle; zero timeout is a non-blocking poll.
        unsafe { WaitForSingleObject(self.handle(), 0) == WAIT_OBJECT_0 }
    }
}

impl Drop for StopEvent {
    fn drop(&mut self) {
        if self.raw != 0 {
            let raw = self.raw;
            self.raw = 0;
            // SAFETY: last owner is being dropped; the handle was created here
            // and is never closed elsewhere.
            unsafe {
                let _ = CloseHandle(HANDLE(raw as *mut c_void));
            }
        }
    }
}

/// Run an FFI callback body with `catch_unwind`; on panic return `fallback`.
///
/// A panic must never unwind across an `extern "system"` boundary (with
/// `panic = "unwind"` that aborts the process). Used by the mouse hook
/// callback's target resolution and by all `Enum*` callbacks.
pub(crate) fn guard_ffi<R>(fallback: R, body: impl FnOnce() -> R) -> R {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(body)).unwrap_or(fallback)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stop_event_signals_and_stays_signaled() {
        let event = StopEvent::new().expect("stop event must be created");
        assert!(!event.is_signaled());
        event.signal();
        assert!(event.is_signaled());
        event.signal();
        assert!(event.is_signaled());
    }

    #[test]
    fn guard_ffi_contains_panics_and_returns_fallback() {
        assert_eq!(guard_ffi(0, || 7), 7);
        assert_eq!(guard_ffi(0, || panic!("test panic inside FFI callback")), 0);
        assert!(!guard_ffi(false, || panic!(
            "test panic inside FFI callback"
        )));
    }
}
