//! Running user-facing apps for pickers (`list_running_apps`).

use super::window_process::{class_name, resolve_core, window_pid, window_title};
use crate::classify::{is_internal_webview_window, is_shell_host_process, is_shell_window_class};
use crate::util::{current_pid, init_dpi_awareness};
use crate::RunningApp;
use std::collections::HashMap;
use windows::core::BOOL;
use windows::Win32::Foundation::{HWND, LPARAM};
use windows::Win32::UI::WindowsAndMessaging::{EnumWindows, IsWindowVisible};

// ---------------------------------------------------------------------------
// Running apps
// ---------------------------------------------------------------------------

struct WindowEnumState {
    items: Vec<(HWND, u32, String)>,
}

unsafe extern "system" fn enum_running_window_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    // A panic inside the callback body must never unwind across the FFI
    // boundary; treat it as "skip this window and keep enumerating".
    crate::util::guard_ffi(BOOL(1), || unsafe {
        // SAFETY: `lparam` is the `&mut WindowEnumState` from `list_running_apps`.
        let state = &mut *(lparam.0 as *mut WindowEnumState);
        // SAFETY: plain window queries; all handles come from EnumWindows.
        if !IsWindowVisible(hwnd).as_bool() {
            return BOOL(1);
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
    })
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
