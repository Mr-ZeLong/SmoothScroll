//! `platform_probe` — on-Windows smoke test for `smoothscroll-platform`.
//!
//! Exercises the real Win32 paths without touching the installed SmoothScroll
//! app, its settings, or the autostart registry:
//!   * environment/date/monotonic/reduce-motion/refresh-rate queries
//!   * monitors, foreground app, app under cursor, running apps, input devices
//!   * single-instance mutex + `signal_existing_instance_with_cookie_and_instance` (OpenSettings event)
//!   * tray icon: RGBA HICON add/modify/tooltip, shell rect, click/double-click/
//!     right-click events, TaskbarCreated class lookup, clean removal
//!   * hotkey: register, in-use error, invalid error, swap, real key injection
//!   * `emit_wheel_post` delivered to a probe-owned window (wparam/lparam)
//!   * low-level hook: install, `emit_wheel` vertical (+120/-120) and horizontal
//!     (-120), verify injected/extra_info/delta/axis and that our own marker
//!     frames skip target/device resolution, swallow return path (asserted via
//!     the hook's swallowed counter, both directions), stop latency and
//!     re-install
//!   * pacer: timer cadence at 60/120/160/240 Hz and compositor cadence
//!     (>=2 s samples, |ratio-1| <= 0.03), idle gating, and (via the pacer test
//!     seam) forced compositor-failure -> timer fallback -> compositor retry
//!
//! The full probe refuses (exit 2) while any SmoothScroll runtime is present —
//! a tray host window, the hook host window (survives a failed tray), or a
//! `smoothscroll-app.exe`/`smoothscroll-native.exe` process image — so it can
//! never inject input into a live runtime even when its tray never appeared.
//! `--pacer-only` remains live-safe and the only mode allowed alongside a
//! runtime.
//!
//! Output goes to stdout and, with `--log <path>`, to a UTF-8 file (avoids
//! console-codepage issues when launched from WSL). Exit code 0 = all checks
//! passed, 1 = at least one failed, 2 = usage error / refused (live runtime),
//! 3 = no failures but at least one check was skipped (DWM throttled, input
//! blocked by UIPI, ...): the run was not fully evaluated and is not a pass.
#![cfg(windows)]

use std::fs::File;
use std::io::Write;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use smoothscroll_core::routing::Axis;
use smoothscroll_core::settings::parse_hotkey;
use smoothscroll_platform as platform;

use windows::core::{BOOL, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetDoubleClickTime, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT,
    KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, MOUSEEVENTF_MOVE, MOUSEINPUT, VIRTUAL_KEY, VK_CONTROL,
    VK_LWIN, VK_MENU, VK_SHIFT,
};
use windows::Win32::UI::Shell::{Shell_NotifyIconGetRect, NOTIFYICONIDENTIFIER};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, EnumWindows, FindWindowW,
    GetClassNameW, PeekMessageW, PostMessageW, RegisterClassExW, RegisterWindowMessageW,
    TranslateMessage, PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMESUSPEND, PBT_APMSUSPEND, PM_REMOVE,
    WINDOW_EX_STYLE, WM_APP, WM_DISPLAYCHANGE, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_MOUSEHWHEEL, WM_MOUSEWHEEL, WM_POWERBROADCAST, WM_RBUTTONUP, WM_WTSSESSION_CHANGE,
    WNDCLASSEXW, WNDPROC, WS_OVERLAPPED, WTS_SESSION_LOCK, WTS_SESSION_UNLOCK,
};

// Keep in sync with `tray.rs` (private internals the probe simulates).
const TRAY_CALLBACK_MSG: u32 = WM_APP + 0x53;

// ---------------------------------------------------------------------------
// Logging / checks
// ---------------------------------------------------------------------------

struct Logger {
    file: Option<File>,
}

impl Logger {
    fn line(&mut self, text: impl AsRef<str>) {
        let text = text.as_ref();
        println!("{text}");
        if let Some(file) = self.file.as_mut() {
            let _ = writeln!(file, "{text}");
            let _ = file.flush();
        }
    }
    fn section(&mut self, title: &str) {
        self.line("");
        self.line(format!("== {title} =="));
    }
}

struct Checks {
    passed: usize,
    failed: usize,
    skipped: usize,
}

impl Checks {
    fn new() -> Self {
        Self {
            passed: 0,
            failed: 0,
            skipped: 0,
        }
    }
    fn check(&mut self, log: &mut Logger, name: &str, ok: bool, detail: impl AsRef<str>) -> bool {
        if ok {
            self.passed += 1;
            log.line(format!("[PASS] {name} — {}", detail.as_ref()));
        } else {
            self.failed += 1;
            log.line(format!("[FAIL] {name} — {}", detail.as_ref()));
        }
        ok
    }
    /// Record a check that cannot be evaluated in this environment (e.g. DWM
    /// composition cadence while the desktop is locked/idle). Does not fail the run.
    fn skip(&mut self, log: &mut Logger, name: &str, detail: impl AsRef<str>) {
        self.skipped += 1;
        log.line(format!("[SKIP] {name} — {}", detail.as_ref()));
    }
}

// ---------------------------------------------------------------------------
// Small Win32 helpers
// ---------------------------------------------------------------------------

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn find_window(class: &str) -> Option<HWND> {
    let cls = wide(class);
    match unsafe { FindWindowW(PCWSTR(cls.as_ptr()), PCWSTR::null()) } {
        Ok(h) if !h.0.is_null() => Some(h),
        _ => None,
    }
}

/// True when any SmoothScroll tray host window exists: the default class or a
/// per-config-dir instance class (`SmoothScrollTrayHostNative_<instance>`).
fn any_tray_host_running() -> bool {
    struct Search {
        found: bool,
    }
    unsafe extern "system" fn proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: lparam is our `&mut Search` for the duration of EnumWindows.
        let state = unsafe { &mut *(lparam.0 as *mut Search) };
        let mut buf = [0u16; 256];
        // SAFETY: valid HWND and buffer; returns copied UTF-16 length.
        let n = unsafe { GetClassNameW(hwnd, &mut buf) };
        if n > 0 {
            let class = String::from_utf16_lossy(&buf[..n as usize]);
            let suffix = format!("{}_", platform::TRAY_WINDOW_CLASS);
            if class == platform::TRAY_WINDOW_CLASS || class.starts_with(&suffix) {
                state.found = true;
                return BOOL(0);
            }
        }
        BOOL(1)
    }
    let mut state = Search { found: false };
    // SAFETY: callback and state pointer are valid for the call.
    let _ = unsafe { EnumWindows(Some(proc), LPARAM(&mut state as *mut Search as isize)) };
    state.found
}

/// Hidden hook-host window class (from the platform crate's
/// `HOOK_WINDOW_CLASS`). The runtime creates this host before the tray icon and
/// it survives a tray-creation failure or tray-host teardown, so it detects a
/// live runtime whose tray is absent.
const HOOK_HOST_WINDOW_CLASS: &str = platform::HOOK_WINDOW_CLASS;

/// Image names a SmoothScroll runtime runs as: the workspace debug/release
/// binary (`smoothscroll-app.exe`) and the installed name
/// (`smoothscroll-native.exe`). Exact (case-insensitive) match so unrelated
/// test/helper binaries such as `smoothscroll_app-<hash>.exe` or
/// `platform_probe.exe` are not mistaken for a runtime.
fn is_runtime_image_name(name: &str) -> bool {
    name.eq_ignore_ascii_case("smoothscroll-app.exe")
        || name.eq_ignore_ascii_case("smoothscroll-native.exe")
}

/// NUL-terminated executable name from a `PROCESSENTRY32W` entry.
fn process_entry_name(entry: &PROCESSENTRY32W) -> String {
    let end = entry
        .szExeFile
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(entry.szExeFile.len());
    String::from_utf16_lossy(&entry.szExeFile[..end])
}

/// All running SmoothScroll runtime process images other than this process.
fn running_runtime_processes() -> Vec<(u32, String)> {
    let mut found = Vec::new();
    // SAFETY: snapshot handle is closed before returning; `entry` is sized and
    // initialized; Process32FirstW/NextW only fill that buffer.
    let Ok(snapshot) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
        return found;
    };
    let me = std::process::id();
    let mut entry = PROCESSENTRY32W {
        dwSize: size_of::<PROCESSENTRY32W>() as u32,
        ..Default::default()
    };
    // SAFETY: valid snapshot handle and entry buffer; the snapshot is closed
    // exactly once here after enumeration.
    unsafe {
        let mut more = Process32FirstW(snapshot, &mut entry).is_ok();
        while more {
            if entry.th32ProcessID != 0 && entry.th32ProcessID != me {
                let name = process_entry_name(&entry);
                if is_runtime_image_name(&name) {
                    found.push((entry.th32ProcessID, name));
                }
            }
            more = Process32NextW(snapshot, &mut entry).is_ok();
        }
        let _ = CloseHandle(snapshot);
    }
    found
}

/// First running SmoothScroll runtime process image other than this process.
fn find_running_runtime_process() -> Option<(u32, String)> {
    running_runtime_processes().into_iter().next()
}

/// Why the full probe must refuse to run, if a SmoothScroll runtime is present.
/// Checks tray host windows (default and per-instance), the hook host window
/// (present even when tray creation failed/was torn down), and finally a
/// process-image scan (covers custom config dirs and tray-less runtimes).
fn running_runtime_indicator() -> Option<String> {
    if any_tray_host_running() {
        return Some(format!(
            "tray host window ({} or {}_<instance>)",
            platform::TRAY_WINDOW_CLASS,
            platform::TRAY_WINDOW_CLASS
        ));
    }
    if find_window(HOOK_HOST_WINDOW_CLASS).is_some() {
        return Some(format!("hook host window ({HOOK_HOST_WINDOW_CLASS})"));
    }
    find_running_runtime_process().map(|(pid, name)| format!("runtime process {name} (pid {pid})"))
}

// ---------------------------------------------------------------------------
// Environment
// ---------------------------------------------------------------------------

fn probe_env(log: &mut Logger, checks: &mut Checks) {
    log.section("environment");
    let exe = std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_else(|e| format!("<err: {e}>"));
    let pid = std::process::id();
    let mono_a = platform::monotonic_ms();
    thread::sleep(Duration::from_millis(20));
    let mono_b = platform::monotonic_ms();
    let date = platform::local_date_string();
    let cursor = platform::cursor_position();
    let primary_hz = platform::primary_refresh_hz();
    let cursor_hz = platform::cursor_refresh_hz();
    let reduce_motion = platform::is_os_reduce_motion();
    let autostart = platform::autostart_enabled();

    log.line(format!("exe={exe}"));
    log.line(format!("pid={pid}"));
    log.line(format!(
        "monotonic_ms={mono_a}..{mono_b} (delta={})",
        mono_b.saturating_sub(mono_a)
    ));
    log.line(format!("local_date={date}"));
    log.line(format!("cursor_position=({},{})", cursor.0, cursor.1));
    log.line(format!(
        "primary_refresh_hz={primary_hz} cursor_refresh_hz={cursor_hz}"
    ));
    log.line(format!("os_reduce_motion={reduce_motion}"));
    log.line(format!(
        "autostart_enabled={autostart} (read-only; not modified by probe)"
    ));

    checks.check(
        log,
        "monotonic_ms advances",
        mono_b >= mono_a && mono_b > 0,
        format!("{mono_a} -> {mono_b}"),
    );
    let date_ok = date.len() == 10
        && date.as_bytes()[4] == b'-'
        && date.as_bytes()[7] == b'-'
        && date
            .chars()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit());
    checks.check(log, "local_date_string format", date_ok, format!("{date}"));
    checks.check(
        log,
        "refresh rates",
        primary_hz > 1 && cursor_hz > 1,
        format!("primary={primary_hz}Hz cursor={cursor_hz}Hz"),
    );
}

// ---------------------------------------------------------------------------
// Monitors
// ---------------------------------------------------------------------------

fn probe_monitors(log: &mut Logger, checks: &mut Checks) {
    log.section("monitors");
    let monitors = platform::list_monitors();
    let mut all_ok = !monitors.is_empty();
    let mut primaries = 0usize;
    for (i, m) in monitors.iter().enumerate() {
        log.line(format!(
            "[{i}] device={} friendly={:?} pos=({},{}) size={}x{} work=({},{}) {}x{} primary={} refresh={}Hz dpi={}",
            m.device_name,
            m.friendly_name,
            m.x,
            m.y,
            m.width_px,
            m.height_px,
            m.work_x,
            m.work_y,
            m.work_width_px,
            m.work_height_px,
            m.is_primary,
            m.refresh_hz,
            m.dpi
        ));
        if m.is_primary {
            primaries += 1;
        }
        if m.width_px <= 0
            || m.height_px <= 0
            || m.work_width_px <= 0
            || m.work_height_px <= 0
            || m.refresh_hz <= 1
            || m.dpi < 48
            || m.device_name.is_empty()
            || m.friendly_name.is_empty()
        {
            all_ok = false;
        }
    }
    checks.check(
        log,
        "monitors enumerated",
        all_ok && primaries == 1,
        format!(
            "{} monitor(s), {} primary, all fields sane",
            monitors.len(),
            primaries
        ),
    );
}

// ---------------------------------------------------------------------------
// Apps: foreground / under cursor / running apps
// ---------------------------------------------------------------------------

fn describe_target(t: &platform::AppTarget) -> String {
    format!(
        "hwnd=0x{:X} pid={} process={:?} display={:?} title={:?} monitor={:?}/{:?} height={} elevated={} windows_app={} exe={:?}",
        t.hwnd as usize,
        t.pid,
        t.process_name,
        t.display_name,
        t.title,
        t.monitor_device,
        t.monitor_friendly,
        t.monitor_height_px,
        t.is_elevated,
        t.is_windows_app,
        t.exe_path
    )
}

fn probe_apps(log: &mut Logger, checks: &mut Checks) {
    log.section("apps");

    let fg = platform::foreground_app();
    match &fg {
        Some(t) => log.line(format!("foreground: {}", describe_target(t))),
        None => log.line("foreground: <none>"),
    }
    checks.check(
        log,
        "foreground_app resolves",
        fg.as_ref()
            .map(|t| t.pid != 0 && !t.process_name.is_empty())
            .unwrap_or(false),
        fg.as_ref()
            .map(|t| {
                format!(
                    "pid={} process={} title={:?}",
                    t.pid, t.process_name, t.title
                )
            })
            .unwrap_or_else(|| "None".to_owned()),
    );

    let under = platform::app_under_cursor();
    match &under {
        Some(t) => log.line(format!("under_cursor: {}", describe_target(t))),
        None => log.line("under_cursor: <none>"),
    }
    checks.check(
        log,
        "app_under_cursor resolves",
        under
            .as_ref()
            .map(|t| t.pid != 0 && !t.process_name.is_empty())
            .unwrap_or(false),
        under
            .as_ref()
            .map(|t| {
                format!(
                    "pid={} process={} monitor={} elevated={} windows_app={}",
                    t.pid, t.process_name, t.monitor_device, t.is_elevated, t.is_windows_app
                )
            })
            .unwrap_or_else(|| "None".to_owned()),
    );

    if let Some(fg) = &fg {
        let again = platform::app_from_hwnd(fg.hwnd);
        let consistent = again
            .as_ref()
            .map(|t| t.pid == fg.pid && t.process_name == fg.process_name && t.hwnd == fg.hwnd)
            .unwrap_or(false);
        checks.check(
            log,
            "app_from_hwnd(foreground.hwnd) consistent",
            consistent,
            match &again {
                Some(t) => format!(
                    "pid={} process={} hwnd=0x{:X}",
                    t.pid, t.process_name, t.hwnd as usize
                ),
                None => "None".to_owned(),
            },
        );
    }

    let apps = platform::list_running_apps();
    log.line(format!("running_apps: count={}", apps.len()));
    for (i, app) in apps.iter().take(10).enumerate() {
        log.line(format!(
            "[{i}] display={:?} process={} pid={} title={:?} exe={:?}",
            app.display_name, app.process_name, app.pid, app.title, app.exe_path
        ));
    }
    if apps.len() > 10 {
        log.line(format!("... +{} more", apps.len() - 10));
    }

    let mut seen = std::collections::HashSet::new();
    let deduped = apps.iter().all(|a| seen.insert(a.process_name.as_str()));
    let sorted = apps.windows(2).all(|w| {
        let a = w[0].display_name.to_lowercase();
        let b = w[1].display_name.to_lowercase();
        a < b || (a == b && w[0].process_name <= w[1].process_name)
    });
    let me = std::process::id();
    let excludes_self = apps.iter().all(|a| a.pid != me);
    checks.check(
        log,
        "list_running_apps sane",
        !apps.is_empty()
            && deduped
            && sorted
            && excludes_self
            && apps.iter().all(|a| !a.process_name.is_empty()),
        format!(
            "count={} deduped={deduped} sorted={sorted} excludes_self={excludes_self}",
            apps.len()
        ),
    );
}

// ---------------------------------------------------------------------------
// Input devices
// ---------------------------------------------------------------------------

fn probe_input(log: &mut Logger, checks: &mut Checks) {
    log.section("input devices");
    let devices = platform::list_input_devices();
    for (i, d) in devices.iter().enumerate() {
        log.line(format!(
            "[{i}] id={} name={:?} transport={}",
            d.id, d.name, d.transport
        ));
    }
    let touchpads = devices
        .iter()
        .filter(|d| d.name.starts_with("Touchpad"))
        .count();
    let mice = devices
        .iter()
        .filter(|d| d.name.starts_with("Mouse"))
        .count();
    let mut ids = std::collections::HashSet::new();
    let unique = devices.iter().all(|d| ids.insert(d.id.clone()));
    checks.check(
        log,
        "list_input_devices",
        !devices.is_empty()
            && unique
            && devices
                .iter()
                .all(|d| !d.id.is_empty() && !d.name.is_empty()),
        format!(
            "{} device(s): {} mouse, {} touchpad, unique={unique}",
            devices.len(),
            mice,
            touchpads
        ),
    );
}

// ---------------------------------------------------------------------------
// Single instance + tray
// ---------------------------------------------------------------------------

fn make_probe_icon(size: u32) -> Vec<u8> {
    let s = size as i32;
    let mut rgba = vec![0u8; (size * size * 4) as usize];
    let radius = s as f32 / 2.0 - 1.0;
    let c = (s as f32 - 1.0) / 2.0;
    for y in 0..s {
        for x in 0..s {
            let dx = x as f32 - c;
            let dy = y as f32 - c;
            let dist = (dx * dx + dy * dy).sqrt();
            if dist <= radius {
                let i = ((y * s + x) * 4) as usize;
                // Blue->teal gradient with a lighter center ring.
                rgba[i] = (40 + (y * 120 / s) as u8) as u8;
                rgba[i + 1] = (120 + (x * 80 / s) as u8) as u8;
                rgba[i + 2] = 230;
                rgba[i + 3] = 255;
            }
        }
    }
    rgba
}

fn tray_icon_rect(hwnd: HWND, icon_id: u32) -> String {
    let ident = NOTIFYICONIDENTIFIER {
        cbSize: size_of::<NOTIFYICONIDENTIFIER>() as u32,
        hWnd: hwnd,
        uID: icon_id,
        ..Default::default()
    };
    match unsafe { Shell_NotifyIconGetRect(&ident) } {
        Ok(r) => format!("rect=({},{},{},{})", r.left, r.top, r.right, r.bottom),
        Err(e) => format!("unavailable ({})", e.message()),
    }
}

/// Single-click delay the tray host uses for a system double-click time:
/// `min(max(dct, 200), 6000) + 15 ms`. Mirrors `tray::left_click_delay_for` in
/// `crates/smoothscroll-platform/src/tray.rs`; the 6000 ms cap is deliberately
/// above Windows' 5000 ms DCT ceiling so a slow double-click never fires the
/// tray's single-click timer first (PS-3). A unit test pins both tables.
const MIN_LEFT_CLICK_DELAY_MS: u32 = 200;
const MAX_LEFT_CLICK_DELAY_MS: u32 = 6000;
const LEFT_CLICK_MARGIN_MS: u32 = 15;
const DEFAULT_DOUBLE_CLICK_MS: u32 = 500;

fn expected_click_delay_ms(dct_ms: u32) -> u32 {
    let base = if dct_ms == 0 {
        DEFAULT_DOUBLE_CLICK_MS
    } else {
        dct_ms.clamp(MIN_LEFT_CLICK_DELAY_MS, MAX_LEFT_CLICK_DELAY_MS)
    };
    base.saturating_add(LEFT_CLICK_MARGIN_MS)
}

/// When the "slow" second click of a double-click lands: inside the system
/// double-click window, after the old hardcoded 250 ms single-click window
/// where the DCT allows it, and at least 250 ms before the tray's single-click
/// timer so the posted `WM_LBUTTONDBLCLK` is queued before any `LeftClick`.
fn slow_double_click_delay_ms(dct_ms: u32) -> u32 {
    let click_delay = expected_click_delay_ms(dct_ms);
    let legacy = if dct_ms >= 320 {
        dct_ms.saturating_sub(150)
    } else {
        (dct_ms / 2).max(60)
    };
    legacy.min(click_delay.saturating_sub(250).max(40))
}

/// Human-readable `SingleInstanceAcquire` variant (for the tri-state check).
fn describe_single_instance_acquire(acquire: &platform::SingleInstanceAcquire) -> String {
    match acquire {
        platform::SingleInstanceAcquire::Acquired(_) => "Acquired".to_owned(),
        platform::SingleInstanceAcquire::AlreadyRunning => "AlreadyRunning".to_owned(),
        platform::SingleInstanceAcquire::Error(e) => format!("Error({e})"),
    }
}

fn probe_tray_and_single_instance(log: &mut Logger, checks: &mut Checks) {
    log.section("single instance + tray");

    // --- single instance mutex (tri-state) --------------------------------------
    // v2.1.3 split `acquire_single_instance_status` into Acquired /
    // AlreadyRunning / Error; the legacy `Option` wrapper conflated
    // AlreadyRunning and Error, so a CreateMutexW failure looked exactly like
    // "another instance is running". Exercise the real variants here instead of
    // the legacy wrapper.
    let name = format!("platform-probe-{}", std::process::id());
    let first = platform::acquire_single_instance_status(&name);
    let second = platform::acquire_single_instance_status(&name);
    let first_acquired = matches!(&first, platform::SingleInstanceAcquire::Acquired(_));
    let second_already = matches!(&second, platform::SingleInstanceAcquire::AlreadyRunning);
    let first_desc = describe_single_instance_acquire(&first);
    let second_desc = describe_single_instance_acquire(&second);
    drop(second);
    let mut first_guard = match first {
        platform::SingleInstanceAcquire::Acquired(guard) => Some(guard),
        _ => None,
    };
    checks.check(
        log,
        "acquire_single_instance_status (Acquired -> AlreadyRunning)",
        first_acquired && second_already,
        format!("first={first_desc} second={second_desc}"),
    );
    let before_signal = platform::signal_existing_instance_with_cookie_and_instance(0, "");
    checks.check(
        log,
        "signal_existing_instance without tray",
        !before_signal,
        format!("returned={before_signal} (no tray host window yet)"),
    );

    // --- tray spawn with a per-launch cookie -----------------------------------
    // Non-zero, unique-ish per run: only posts carrying this exact wParam may
    // open settings / quit the host.
    let cookie: u64 = 0x5343_0000_0000_C0DE ^ ((std::process::id() as u64) << 8);
    let icon = make_probe_icon(32);
    let (tray, rx) = match platform::spawn_tray_with_cookie_and_instance(
        icon,
        32,
        "SmoothScroll platform_probe",
        cookie,
        "",
    ) {
        Ok(v) => v,
        Err(e) => {
            checks.check(
                log,
                "spawn_tray_with_cookie_and_instance",
                false,
                format!("error: {e}"),
            );
            drop(first_guard.take());
            return;
        }
    };
    let icon_id = tray.icon_id();
    log.line(format!(
        "tray: spawn_tray_with_cookie_and_instance ok (instance=\"\", cookie=0x{cookie:016X}, icon_id=0x{icon_id:08X}; RGBA 32x32 icon; stock fallback if CreateIconIndirect failed)"
    ));

    let hwnd = find_window(platform::TRAY_WINDOW_CLASS);
    checks.check(
        log,
        "tray host window class",
        hwnd.is_some(),
        format!(
            "class={} hwnd={:?}",
            platform::TRAY_WINDOW_CLASS,
            hwnd.map(|h| format!("0x{:X}", h.0 as usize))
        ),
    );
    let Some(hwnd) = hwnd else {
        tray.stop();
        drop(first_guard.take());
        return;
    };

    thread::sleep(Duration::from_millis(250));
    let rect = tray_icon_rect(hwnd, icon_id);
    log.line(format!(
        "tray: Shell_NotifyIconGetRect {rect} (informational; overflow may hide it)"
    ));
    checks.check(
        log,
        "tray icon added + non-zero random icon id",
        icon_id != 0 && rect.starts_with("rect="),
        format!("icon_id=0x{icon_id:08X} {rect}"),
    );

    // --- cookie validation: OpenSettings only with the matching cookie -----------
    while rx.try_recv().is_ok() {}
    // A different non-zero cookie matches the class but not the host cookie.
    let wrong_cookie = cookie ^ 1;
    let wrong_cookie_posted = platform::signal_existing_instance_with_cookie(wrong_cookie);
    let wrong_cookie_ev = rx.recv_timeout(Duration::from_millis(250)).ok();
    let signalled = platform::signal_existing_instance_with_cookie(cookie);
    let ev = rx.recv_timeout(Duration::from_millis(800)).ok();
    checks.check(
        log,
        "tray cookie: OpenSettings accepted only with matching cookie (wrong cookie ignored)",
        wrong_cookie_posted
            && wrong_cookie_ev.is_none()
            && signalled
            && ev == Some(platform::TrayEvent::OpenSettings),
        format!(
            "cookie=0x{cookie:016X} wrong_cookie=0x{wrong_cookie:016X} wrong_posted={wrong_cookie_posted} wrong_event={wrong_cookie_ev:?} matched_posted={signalled} event={ev:?}"
        ),
    );

    // --- cookie validation: Quit only with the matching cookie -------------------
    while rx.try_recv().is_ok() {}
    let wrong_quit_posted = platform::signal_runtime_quit_with_cookie(wrong_cookie);
    let wrong_quit_ev = rx.recv_timeout(Duration::from_millis(250)).ok();
    let quit_posted = platform::signal_runtime_quit_with_cookie(cookie);
    let quit_ev = rx.recv_timeout(Duration::from_millis(800)).ok();
    checks.check(
        log,
        "tray cookie: Quit accepted only with matching cookie (wrong cookie ignored)",
        wrong_quit_posted
            && wrong_quit_ev.is_none()
            && quit_posted
            && quit_ev == Some(platform::TrayEvent::Quit),
        format!(
            "cookie=0x{cookie:016X} wrong_cookie=0x{wrong_cookie:016X} wrong_posted={wrong_quit_posted} wrong_event={wrong_quit_ev:?} matched_posted={quit_posted} event={quit_ev:?}"
        ),
    );

    // --- simulated classic tray callbacks ---------------------------------------
    let post_cb = |msg: u32| {
        // Simulate the shell's classic callback message: wParam = icon id,
        // lParam = mouse message.
        let _ = unsafe {
            PostMessageW(
                Some(hwnd),
                TRAY_CALLBACK_MSG,
                WPARAM(icon_id as usize),
                LPARAM(msg as isize),
            )
        };
    };
    let post_cb_id = |id: u32, msg: u32| {
        let _ = unsafe {
            PostMessageW(
                Some(hwnd),
                TRAY_CALLBACK_MSG,
                WPARAM(id as usize),
                LPARAM(msg as isize),
            )
        };
    };

    // Wrong icon id: classic callbacks with a mismatched wParam must be ignored
    // (no toggle/open even for a full click + double-click sequence).
    let wrong_id = icon_id.wrapping_add(1);
    post_cb_id(wrong_id, WM_LBUTTONDOWN);
    post_cb_id(wrong_id, WM_LBUTTONUP);
    post_cb_id(wrong_id, WM_LBUTTONDBLCLK);
    post_cb_id(wrong_id, WM_LBUTTONUP);
    let wrong_ev = rx.recv_timeout(Duration::from_millis(450)).ok();
    checks.check(
        log,
        "tray callback with wrong icon id ignored",
        wrong_ev.is_none(),
        format!("icon_id=0x{icon_id:08X} wrong_id=0x{wrong_id:08X} event_after_450ms={wrong_ev:?}"),
    );

    // Single click: expected only after the system double-click time (+ the
    // tray's 15 ms shell margin), never before it. The expected delay is
    // derived from the live `GetDoubleClickTime()` so the check tracks the
    // tray's policy for every DCT (including DCT > 2 s, where the old 2000 ms
    // clamp fired too early and split a slow double-click).
    let dct_ms = unsafe { GetDoubleClickTime() };
    let click_delay_ms = expected_click_delay_ms(dct_ms);
    post_cb(WM_LBUTTONDOWN);
    post_cb(WM_LBUTTONUP);
    let single_start = Instant::now();
    // Nothing may arrive in the first `click_delay - 80 ms` (timer precision /
    // scheduler jitter margin); the click itself must then arrive.
    let early_wait_ms = click_delay_ms.saturating_sub(80).max(40);
    let early = rx
        .recv_timeout(Duration::from_millis(early_wait_ms as u64))
        .ok();
    let click = rx.recv_timeout(Duration::from_millis(2500)).ok();
    let single_ms = single_start.elapsed().as_millis();
    checks.check(
        log,
        "tray left click delayed by system double-click time",
        early.is_none()
            && click == Some(platform::TrayEvent::LeftClick)
            && single_ms >= (click_delay_ms.saturating_sub(30) as u128)
            && single_ms <= (click_delay_ms as u128 + 1500),
        format!(
            "dct={dct_ms}ms expected_delay={click_delay_ms}ms early_wait={early_wait_ms}ms early={early:?} event={click:?} elapsed={single_ms}ms"
        ),
    );

    // Double click: WM_LBUTTONDBLCLK cancels the pending single click, trailing
    // WM_LBUTTONUP must be ignored (no stray LeftClick afterwards).
    post_cb(WM_LBUTTONDOWN);
    post_cb(WM_LBUTTONUP);
    post_cb(WM_LBUTTONDBLCLK);
    post_cb(WM_LBUTTONUP);
    let dbl = rx.recv_timeout(Duration::from_millis(500)).ok();
    let stray = rx.recv_timeout(Duration::from_millis(450)).ok();
    checks.check(
        log,
        "tray double click (no stray single click)",
        dbl == Some(platform::TrayEvent::LeftDoubleClick) && stray.is_none(),
        format!("event={dbl:?} stray_after_450ms={stray:?}"),
    );

    // Slow double click: the second click lands after the old hardcoded 250 ms
    // window but still inside the system double-click time and safely before
    // the tray's single-click timer (`expected_click_delay_ms`), so the
    // DBLCLK cancels the timer. Must emit only LeftDoubleClick (no stray
    // LeftClick toggling smoothing first). DCT is clamped the same way in the
    // delay formula (6000 > Windows' 5000 ms ceiling), so this stays
    // self-consistent for DCT > 2 s.
    let second_delay_ms = slow_double_click_delay_ms(dct_ms);
    post_cb(WM_LBUTTONDOWN);
    post_cb(WM_LBUTTONUP);
    thread::sleep(Duration::from_millis(second_delay_ms as u64));
    post_cb(WM_LBUTTONDBLCLK);
    post_cb(WM_LBUTTONUP);
    let slow_first = rx
        .recv_timeout(Duration::from_millis(second_delay_ms as u64 + 1500))
        .ok();
    let slow_stray = rx.recv_timeout(Duration::from_millis(450)).ok();
    checks.check(
        log,
        "tray slow double click (>250ms, within system DCT) no stray single click",
        slow_first == Some(platform::TrayEvent::LeftDoubleClick) && slow_stray.is_none(),
        format!(
            "dct={dct_ms}ms expected_click_delay={click_delay_ms}ms second_click_at={second_delay_ms}ms first={slow_first:?} stray_after_450ms={slow_stray:?}"
        ),
    );

    // Right click: cursor position captured at event time.
    let before_rc = platform::cursor_position();
    post_cb(WM_RBUTTONUP);
    let rc = rx.recv_timeout(Duration::from_millis(500)).ok();
    let rc_ok = match &rc {
        Some(platform::TrayEvent::RightClick { x, y }) => {
            (x - before_rc.0).abs() <= 3 && (y - before_rc.1).abs() <= 3
        }
        _ => false,
    };
    checks.check(
        log,
        "tray right click with cursor position",
        rc_ok,
        format!("event={rc:?} cursor={before_rc:?}"),
    );

    // --- tooltip update ----------------------------------------------------------
    tray.set_tooltip("SmoothScroll platform_probe (tooltip updated)");
    thread::sleep(Duration::from_millis(150));
    let rect_after = tray_icon_rect(hwnd, icon_id);
    checks.check(
        log,
        "set_tooltip (NIM_MODIFY) keeps icon alive",
        rect_after.starts_with("rect="),
        format!("{rect_after}"),
    );

    // --- TaskbarCreated: simulate an Explorer restart notification ---------------
    let tb_name = wide("TaskbarCreated");
    let tb_msg = unsafe { RegisterWindowMessageW(PCWSTR(tb_name.as_ptr())) };
    let rect_tb = if tb_msg != 0 {
        let _ = unsafe { PostMessageW(Some(hwnd), tb_msg, WPARAM(0), LPARAM(0)) };
        thread::sleep(Duration::from_millis(220));
        tray_icon_rect(hwnd, icon_id)
    } else {
        "RegisterWindowMessageW(TaskbarCreated) returned 0".to_owned()
    };
    checks.check(
        log,
        "tray TaskbarCreated re-add",
        tb_msg != 0 && rect_tb.starts_with("rect="),
        format!("msg=0x{tb_msg:X} {rect_tb}"),
    );

    // --- event-driven system notifications ---------------------------------------
    // Posted to the probe's own tray host to exercise the wndproc handling (the
    // OS broadcasts WM_DISPLAYCHANGE / WM_POWERBROADCAST to top-level windows).
    // WTS registration is best-effort, so the unlock path is verified by posting
    // WM_WTSSESSION_CHANGE directly; real lock/unlock delivery is OS-driven.
    while rx.try_recv().is_ok() {}
    let _ = unsafe { PostMessageW(Some(hwnd), WM_DISPLAYCHANGE, WPARAM(0), LPARAM(0)) };
    let display_ev = rx.recv_timeout(Duration::from_millis(800)).ok();
    checks.check(
        log,
        "tray WM_DISPLAYCHANGE -> DisplayChanged",
        display_ev == Some(platform::TrayEvent::DisplayChanged),
        format!("event={display_ev:?}"),
    );

    while rx.try_recv().is_ok() {}
    // Power resume is coalesced **by kind** with a ~2 s cooldown: the first
    // resume payload emits one SystemResume; the immediately following
    // alternate payload (PBT_APMRESUMESUSPEND) must be coalesced into that
    // event, while a payload after the cooldown window is accepted again.
    let _ = unsafe {
        PostMessageW(
            Some(hwnd),
            WM_POWERBROADCAST,
            WPARAM(PBT_APMRESUMEAUTOMATIC as usize),
            LPARAM(0),
        )
    };
    let resume_auto = rx.recv_timeout(Duration::from_millis(800)).ok();
    let _ = unsafe {
        PostMessageW(
            Some(hwnd),
            WM_POWERBROADCAST,
            WPARAM(PBT_APMRESUMESUSPEND as usize),
            LPARAM(0),
        )
    };
    let resume_suspend_immediate = rx.recv_timeout(Duration::from_millis(300)).ok();
    // Wait past the ~2 s power cooldown, then post the alternate payload
    // again: it must now produce a fresh SystemResume (cooldown expiry works,
    // and the payload itself is ignored).
    thread::sleep(Duration::from_millis(2200));
    let _ = unsafe {
        PostMessageW(
            Some(hwnd),
            WM_POWERBROADCAST,
            WPARAM(PBT_APMRESUMESUSPEND as usize),
            LPARAM(0),
        )
    };
    let resume_suspend_after_cooldown = rx.recv_timeout(Duration::from_millis(800)).ok();
    checks.check(
        log,
        "tray WM_POWERBROADCAST resume coalesced by kind, accepted again after cooldown",
        resume_auto == Some(platform::TrayEvent::SystemResume)
            && resume_suspend_immediate.is_none()
            && resume_suspend_after_cooldown == Some(platform::TrayEvent::SystemResume),
        format!(
            "resume_automatic={resume_auto:?} immediate_alternate={resume_suspend_immediate:?} \
             (must be None inside 2s cooldown) after_cooldown_alternate={resume_suspend_after_cooldown:?}"
        ),
    );

    while rx.try_recv().is_ok() {}
    let _ = unsafe {
        PostMessageW(
            Some(hwnd),
            WM_POWERBROADCAST,
            WPARAM(PBT_APMSUSPEND as usize),
            LPARAM(0),
        )
    };
    let suspend_ev = rx.recv_timeout(Duration::from_millis(300)).ok();
    checks.check(
        log,
        "tray WM_POWERBROADCAST non-resume ignored",
        suspend_ev.is_none(),
        format!("suspend_event={suspend_ev:?}"),
    );

    while rx.try_recv().is_ok() {}
    let _ = unsafe {
        PostMessageW(
            Some(hwnd),
            WM_WTSSESSION_CHANGE,
            WPARAM(WTS_SESSION_UNLOCK as usize),
            LPARAM(0),
        )
    };
    let unlock_ev = rx.recv_timeout(Duration::from_millis(800)).ok();
    let _ = unsafe {
        PostMessageW(
            Some(hwnd),
            WM_WTSSESSION_CHANGE,
            WPARAM(WTS_SESSION_LOCK as usize),
            LPARAM(0),
        )
    };
    let lock_ev = rx.recv_timeout(Duration::from_millis(300)).ok();
    checks.check(
        log,
        "tray WM_WTSSESSION_CHANGE unlock -> SessionUnlocked (lock ignored)",
        unlock_ev == Some(platform::TrayEvent::SessionUnlocked) && lock_ev.is_none(),
        format!("unlock_event={unlock_ev:?} lock_event={lock_ev:?}"),
    );

    // --- stop / cleanup -----------------------------------------------------------
    let t0 = Instant::now();
    tray.stop();
    let stop_ms = t0.elapsed().as_millis();
    thread::sleep(Duration::from_millis(120));
    let gone = find_window(platform::TRAY_WINDOW_CLASS).is_none();
    let signal_after = platform::signal_existing_instance_with_cookie(cookie);
    let rect_stopped = tray_icon_rect(hwnd, icon_id);
    let icon_removed = !rect_stopped.starts_with("rect=");
    checks.check(
        log,
        "tray stop removes icon+window",
        gone && !signal_after && icon_removed,
        format!(
            "window_gone={gone} signal_after={signal_after} icon_get_rect_after_stop={rect_stopped} stop={stop_ms}ms"
        ),
    );

    // --- per-config instance classes: isolation + unique icon ids ----------------
    // Two tray hosts in different instance classes must not cross-signal each
    // other; the default class must stay unused; each spawn gets its own random
    // icon id.
    let inst_a = format!("prb{:x}a", std::process::id() & 0xFFFF);
    let inst_b = format!("prb{:x}b", std::process::id() & 0xFFFF);
    let cookie_a: u64 = 0xC0DE_0000_0000_00A1;
    let cookie_b: u64 = 0xC0DE_0000_0000_00B2;
    let spawn_inst = |inst: &str, c: u64| {
        platform::spawn_tray_with_cookie_and_instance(
            make_probe_icon(32),
            32,
            "SmoothScroll platform_probe instance",
            c,
            inst,
        )
    };
    match (spawn_inst(&inst_a, cookie_a), spawn_inst(&inst_b, cookie_b)) {
        (Ok((tray_a, rx_a)), Ok((tray_b, rx_b))) => {
            let class_a = format!("{}_{}", platform::TRAY_WINDOW_CLASS, inst_a);
            let class_b = format!("{}_{}", platform::TRAY_WINDOW_CLASS, inst_b);
            let hwnd_a = find_window(&class_a);
            let hwnd_b = find_window(&class_b);
            let default_absent = find_window(platform::TRAY_WINDOW_CLASS).is_none();
            let icon_a = tray_a.icon_id();
            let icon_b = tray_b.icon_id();
            while rx_a.try_recv().is_ok() {}
            while rx_b.try_recv().is_ok() {}

            // A's cookie posted to B's instance class: delivered to B and ignored
            // (cookie mismatch); A (different class) never sees it.
            let cross_wrong =
                platform::signal_existing_instance_with_cookie_and_instance(cookie_a, &inst_b);
            let a_none_1 = rx_a.recv_timeout(Duration::from_millis(250)).ok();
            let b_none_1 = rx_b.recv_timeout(Duration::from_millis(250)).ok();
            // Correct instance + cookie: only A gets OpenSettings.
            let hit_a =
                platform::signal_existing_instance_with_cookie_and_instance(cookie_a, &inst_a);
            let a_open = rx_a.recv_timeout(Duration::from_millis(800)).ok();
            let b_none_2 = rx_b.recv_timeout(Duration::from_millis(200)).ok();
            // Default-class signal must not find an instance-class tray.
            let default_sig = platform::signal_existing_instance_with_cookie(0);
            // Quit: correct instance + cookie: only B gets Quit.
            let hit_b_quit =
                platform::signal_runtime_quit_with_cookie_and_instance(cookie_b, &inst_b);
            let b_quit = rx_b.recv_timeout(Duration::from_millis(800)).ok();
            let a_none_3 = rx_a.recv_timeout(Duration::from_millis(200)).ok();
            let ok = hwnd_a.is_some()
                && hwnd_b.is_some()
                && hwnd_a != hwnd_b
                && default_absent
                && icon_a != 0
                && icon_b != 0
                && icon_a != icon_b
                && cross_wrong
                && a_none_1.is_none()
                && b_none_1.is_none()
                && hit_a
                && a_open == Some(platform::TrayEvent::OpenSettings)
                && b_none_2.is_none()
                && !default_sig
                && hit_b_quit
                && b_quit == Some(platform::TrayEvent::Quit)
                && a_none_3.is_none();
            tray_a.stop();
            tray_b.stop();
            checks.check(
                log,
                "tray instance classes isolate signalling + per-launch icon ids differ",
                ok,
                format!(
                    "inst_a={inst_a} inst_b={inst_b} hwnd_a={hwnd_a:?} hwnd_b={hwnd_b:?} default_absent={default_absent} icon_a=0x{icon_a:08X} icon_b=0x{icon_b:08X} cross_wrong_posted={cross_wrong} cross_wrong_events=({a_none_1:?},{b_none_1:?}) hit_a={hit_a} a_event={a_open:?} b_after_a={b_none_2:?} default_posted={default_sig} hit_b_quit={hit_b_quit} b_quit={b_quit:?} a_after_b={a_none_3:?}"
                ),
            );
        }
        (a, b) => {
            let msg = match (a, b) {
                (Err(e), _) | (_, Err(e)) => e,
                _ => "unreachable".to_owned(),
            };
            checks.check(
                log,
                "tray instance classes isolate signalling + per-launch icon ids differ",
                false,
                format!("spawn_tray_with_cookie_and_instance failed: {msg}"),
            );
        }
    }

    drop(first_guard.take());
    let third = platform::acquire_single_instance_status(&name);
    let third_acquired = matches!(&third, platform::SingleInstanceAcquire::Acquired(_));
    let third_desc = describe_single_instance_acquire(&third);
    drop(third);
    checks.check(
        log,
        "SingleInstance release (status Acquired again)",
        third_acquired,
        format!("re-acquired after release={third_acquired} ({third_desc})"),
    );
}

// ---------------------------------------------------------------------------
// Hotkey
// ---------------------------------------------------------------------------

/// Send one key event; returns true only when `SendInput` inserted it.
///
/// `SendInput` returns 0 (or fewer than requested) when input injection is
/// blocked — notably by UIPI when the foreground window belongs to a
/// higher-integrity process. Callers use this to SKIP injection-dependent
/// checks with a clear reason instead of reporting a hotkey failure (PS-2).
fn send_key(vk: VIRTUAL_KEY, up: bool) -> bool {
    let flags = if up {
        KEYEVENTF_KEYUP
    } else {
        KEYBD_EVENT_FLAGS(0)
    };
    let input = INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    };
    // SAFETY: one fully initialised keyboard INPUT; SendInput only reads it.
    unsafe { SendInput(&[input], size_of::<INPUT>() as i32) == 1 }
}

fn mouse_move_input(dx: i32, dy: i32) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: 0,
                dwFlags: MOUSEEVENTF_MOVE,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// Move the cursor 1 px toward the screen interior and immediately back, so the
/// low-level hook sees real non-wheel mouse events for the activity counter
/// while the cursor ends where it started (net displacement 0).
///
/// Returns false when `SendInput` inserted fewer than both moves (e.g. blocked
/// by UIPI because the foreground window belongs to an elevated process).
fn jiggle_cursor_once() -> bool {
    let (x, _) = platform::cursor_position();
    let dx = if x > 0 { -1 } else { 1 };
    let inputs = [mouse_move_input(dx, 0), mouse_move_input(-dx, 0)];
    // SAFETY: two fully initialised mouse INPUTs; SendInput only reads them.
    let sent = unsafe { SendInput(&inputs, size_of::<INPUT>() as i32) };
    sent == 2
}

/// Outcome of synthesizing an accelerator through `SendInput`.
struct InjectionReport {
    inserted: u32,
    expected: u32,
}

impl InjectionReport {
    /// True when every key event was inserted (the chord really reached the OS).
    fn complete(&self) -> bool {
        self.expected > 0 && self.inserted == self.expected
    }
    fn describe(&self) -> String {
        format!("inserted {}/{} key events", self.inserted, self.expected)
    }
}

/// True when a hotkey registration error is the documented "already
/// registered" failure (Win32 1409 / HRESULT 0x80070581, or the localized
/// message text) rather than just any error.
fn is_hotkey_in_use_error(err: &str) -> bool {
    let lower = err.to_ascii_lowercase();
    err.contains("0x80070581")
        || err.contains("0x581")
        || lower.contains("already")
        || lower.contains("in use")
        || err.contains("已注册")
        || err.contains("占用")
}

/// Synthesize the accelerator through `SendInput` so the registered hotkey's
/// `WM_HOTKEY` path is exercised end-to-end.
///
/// Returns how many of the expected key events `SendInput` actually inserted:
/// fewer means input injection was blocked (UIPI / elevated foreground), which
/// must not be reported as a hotkey failure. The trigger key is held for 80 ms
/// (was 35 ms): the physical-key confirmation requires the registered
/// modifiers to still be physically down when the hotkey thread handles
/// `WM_HOTKEY`, so a longer hold keeps the check an honest signal under load.
fn trigger_accelerator(accel: &str) -> InjectionReport {
    let Some(parsed) = parse_hotkey(accel) else {
        return InjectionReport {
            inserted: 0,
            expected: 0,
        };
    };
    let mut mods: Vec<VIRTUAL_KEY> = Vec::new();
    if parsed.ctrl {
        mods.push(VK_CONTROL);
    }
    if parsed.alt {
        mods.push(VK_MENU);
    }
    if parsed.shift {
        mods.push(VK_SHIFT);
    }
    if parsed.win {
        mods.push(VK_LWIN);
    }
    let expected = (mods.len() * 2 + 2) as u32;
    let mut inserted = 0u32;
    fn send_counted(inserted: &mut u32, vk: VIRTUAL_KEY, up: bool) {
        if send_key(vk, up) {
            *inserted += 1;
        }
    }
    for m in &mods {
        send_counted(&mut inserted, *m, false);
        thread::sleep(Duration::from_millis(15));
    }
    let key = VIRTUAL_KEY(parsed.vk as u16);
    send_counted(&mut inserted, key, false);
    thread::sleep(Duration::from_millis(80));
    send_counted(&mut inserted, key, true);
    for m in mods.iter().rev() {
        thread::sleep(Duration::from_millis(15));
        send_counted(&mut inserted, *m, true);
    }
    InjectionReport { inserted, expected }
}

/// Evaluate one injection-dependent hotkey check.
///
/// * registration/state half failed -> FAIL (an honest product failure);
/// * registration okay but `SendInput` was blocked -> SKIP with the injected
///   count and the UIPI/elevated-foreground hint (never a fake FAIL);
/// * otherwise -> the real delivery assertion.
fn hotkey_delivery_check(
    log: &mut Logger,
    checks: &mut Checks,
    name: &str,
    structural_ok: bool,
    detail: &str,
    report: &InjectionReport,
    delivery_ok: bool,
) {
    if !structural_ok {
        checks.check(
            log,
            name,
            false,
            format!(
                "{detail}; injection={} delivery_ok={delivery_ok}",
                report.describe()
            ),
        );
    } else if !report.complete() {
        checks.skip(
            log,
            name,
            format!(
                "{detail}; WM_HOTKEY delivery half skipped: SendInput {} (input injection blocked, e.g. UIPI with an elevated foreground window)",
                report.describe()
            ),
        );
    } else {
        checks.check(
            log,
            name,
            delivery_ok,
            format!(
                "{detail}; injection={} delivery_ok={delivery_ok}",
                report.describe()
            ),
        );
    }
}

fn probe_hotkey(log: &mut Logger, checks: &mut Checks) {
    log.section("hotkey");
    let (hk1, rx1) = platform::spawn_hotkey();
    let (hk2, _rx2) = platform::spawn_hotkey();

    let pairs = [
        ("Ctrl+Alt+Shift+F12", "Ctrl+Alt+Shift+F11"),
        ("Ctrl+Alt+Shift+F10", "Ctrl+Alt+Shift+F9"),
        ("Ctrl+Alt+Shift+F8", "Ctrl+Alt+Shift+F7"),
    ];
    let mut chosen: Option<(&str, &str)> = None;
    let mut register_errors: Vec<String> = Vec::new();
    for (a, b) in pairs {
        match hk1.set(a) {
            Ok(()) => {
                chosen = Some((a, b));
                break;
            }
            Err(e) => register_errors.push(format!("{a}: {e}")),
        }
    }
    let Some((accel_a, accel_b)) = chosen else {
        checks.check(
            log,
            "hotkey registration",
            false,
            format!(
                "no candidate accelerator could be registered: {}",
                register_errors.join("; ")
            ),
        );
        hk2.stop();
        hk1.stop();
        return;
    };
    checks.check(
        log,
        "hotkey register",
        hk1.is_available(),
        format!(
            "registered {accel_a} on an available window-scoped host (previous participant errors: {})",
            register_errors.len()
        ),
    );

    // Second service tries to take the same accelerator -> the documented
    // "already registered" error (Win32 1409 / HRESULT 0x80070581), not just
    // any error string.
    let dup = hk2.set(accel_a);
    let dup_is_in_use = dup
        .as_ref()
        .err()
        .is_some_and(|e| is_hotkey_in_use_error(e));
    checks.check(
        log,
        "hotkey in-use error surfaced",
        dup_is_in_use,
        match &dup {
            Err(e) => format!("{e} (in_use_code_or_text={dup_is_in_use})"),
            Ok(()) => "unexpectedly succeeded".to_owned(),
        },
    );
    hk2.stop();

    // Invalid accelerator -> error; existing registration is left intact.
    let invalid = hk1.set("NotAKey");
    checks.check(
        log,
        "hotkey invalid accelerator error",
        invalid.is_err(),
        match &invalid {
            Err(e) => format!("{e}"),
            Ok(()) => "unexpectedly succeeded".to_owned(),
        },
    );

    // Trigger the original accelerator: it must still be registered after the
    // failed invalid-set and the failed duplicate attempt by hk2. If SendInput
    // is blocked (UIPI / elevated foreground) the delivery half is SKIPPED with
    // the injected count instead of reporting a hotkey failure (PS-2).
    while rx1.try_recv().is_ok() {}
    let report_a = trigger_accelerator(accel_a);
    let fired = rx1.recv_timeout(Duration::from_millis(1500)).is_ok();
    hotkey_delivery_check(
        log,
        checks,
        "hotkey kept after invalid accelerator + WM_HOTKEY fires",
        invalid.is_err(),
        &format!("accelerator={accel_a} invalid_set_err={}", invalid.is_err()),
        &report_a,
        fired,
    );

    // Swap registration to the second accelerator and trigger it.
    let swapped = hk1.set(accel_b);
    while rx1.try_recv().is_ok() {}
    let report_b = trigger_accelerator(accel_b);
    let fired_b = rx1.recv_timeout(Duration::from_millis(1500)).is_ok();
    hotkey_delivery_check(
        log,
        checks,
        "hotkey swap + WM_HOTKEY fires",
        swapped.is_ok(),
        &format!("sel={accel_b} set_ok={}", swapped.is_ok()),
        &report_b,
        fired_b,
    );

    // Failed swap (target accelerator held by another service) must restore the
    // previous working accelerator. The "kept previous" text and the restored
    // registration are structural; the prior accelerator firing is the
    // injection-dependent half.
    let (hk2b, _rx2b) = platform::spawn_hotkey();
    let hold_a = hk2b.set(accel_a);
    let failed_swap = hk1.set(accel_a);
    let kept_prev = matches!(&failed_swap, Err(e) if e.contains("kept previous"));
    while rx1.try_recv().is_ok() {}
    let report_restore = trigger_accelerator(accel_b);
    let fired_restore = rx1.recv_timeout(Duration::from_millis(1500)).is_ok();
    hk2b.stop();
    hotkey_delivery_check(
        log,
        checks,
        "failed hotkey swap restores previous accelerator",
        hold_a.is_ok() && failed_swap.is_err() && kept_prev,
        &format!(
            "hold_other={} set_result={:?} kept_previous={kept_prev} previous={accel_b}",
            hold_a.is_ok(),
            failed_swap
        ),
        &report_restore,
        fired_restore,
    );

    // Empty/whitespace accelerator: disable, Ok(()), no WM_HOTKEY afterwards.
    let cleared = hk1.set("   ");
    while rx1.try_recv().is_ok() {}
    let report_clear = trigger_accelerator(accel_b);
    let no_event = matches!(
        rx1.recv_timeout(Duration::from_millis(600)),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout)
    );
    hotkey_delivery_check(
        log,
        checks,
        "empty accelerator disables hotkey (Ok(()))",
        cleared.is_ok(),
        &format!("set_result={cleared:?} no_event_after_600ms={no_event}"),
        &report_clear,
        no_event,
    );

    // Re-enable after disabling.
    let reenabled = hk1.set(accel_a);
    while rx1.try_recv().is_ok() {}
    let report_re = trigger_accelerator(accel_a);
    let fired_re = rx1.recv_timeout(Duration::from_millis(1500)).is_ok();
    hotkey_delivery_check(
        log,
        checks,
        "hotkey re-enable after disable + WM_HOTKEY fires",
        reenabled.is_ok(),
        &format!("sel={accel_a} set_ok={}", reenabled.is_ok()),
        &report_re,
        fired_re,
    );

    let t0 = Instant::now();
    hk1.stop();
    let stop_ms = t0.elapsed().as_millis();
    log.line(format!("hotkey: stopped (join {stop_ms}ms)"));
}

// ---------------------------------------------------------------------------
// Pacer
// ---------------------------------------------------------------------------

/// Sample window for each pacer cadence check. Two seconds keeps 60 Hz
/// quantisation (one tick = 1.7%) well inside the ±3% gate, unlike the old
/// 500 ms window where one tick was 3.3% and the `0.4..=1.6` tolerance accepted
/// the old ~0.97 timer bias (PS-1).
const PACER_SAMPLE_MS: u64 = 2000;
/// Cadence gate: `|rate/hz - 1| <= 0.03` (ratio in 0.97..=1.03). The old
/// 0.4..=1.6 window let 58 Hz (0.97), 40 Hz and even half-rate through.
const PACER_RATIO_MIN: f64 = 0.97;
const PACER_RATIO_MAX: f64 = 1.03;
/// Timer check refresh rates: 60/120/160/240 covers common panels and the
/// high-refresh rates where wake-up overhead used to show up as a 2–8% bias.
const PACER_TIMER_HZ: [u32; 4] = [60, 120, 160, 240];

/// `(ratio, expected_ticks)` for a sampled pacer: `ratio = (ticks/elapsed)/hz`;
/// `expected = round(hz * elapsed)` from the real elapsed time.
fn pacer_ratio(ticks: u32, elapsed: f64, hz: u32) -> (f64, u32) {
    let rate = if elapsed > 0.0 {
        ticks as f64 / elapsed
    } else {
        0.0
    };
    let ratio = if hz > 0 { rate / hz as f64 } else { 0.0 };
    let expected = (hz as f64 * elapsed).round() as u32;
    (ratio, expected)
}

fn probe_pacer(log: &mut Logger, checks: &mut Checks) {
    log.section("pacer");
    let primary_hz = platform::primary_refresh_hz();
    let dwm_avg_ms = dwm_flush_avg_ms();
    // A sampling timeout (DwmFlush blocked: locked/display-off/disconnected RDP)
    // or a slow average means composition is not running at refresh cadence:
    // treat it as throttled so the compositor checks skip instead of failing or
    // hanging.
    let compositor_throttled = dwm_avg_ms.map(|ms| ms > 40.0).unwrap_or(true);
    let compositor_available = if compositor_throttled {
        false
    } else {
        dwm_compositor_available()
    };
    let dwm_desc = dwm_avg_ms
        .map(|ms| format!("{ms:.1}ms"))
        .unwrap_or_else(|| "timeout/unknown".to_owned());
    log.line(format!(
        "pacer: DwmFlush sample avg={dwm_desc} compositor_throttled={compositor_throttled} compositor_available={compositor_available} (an active desktop composes at 1 frame; a locked/idle desktop throttles DwmFlush to hundreds of ms; a sampling timeout means composition is blocked)"
    ));

    // Timer cadence at 60/120/160/240 Hz: each sampled for >=2 s and gated at
    // |ratio-1| <= 0.03 (the old 0.4..=1.6 tolerance at a single 60 Hz / 500 ms
    // sample accepted the 58 Hz bias the P2-1 fix was meant to remove).
    for hz in PACER_TIMER_HZ {
        let ticks = Arc::new(AtomicU32::new(0));
        let ticks_cb = Arc::clone(&ticks);
        let pacer = platform::spawn_pacer(platform::PacerMode::Timer, hz, None, None, move || {
            ticks_cb.fetch_add(1, Ordering::Relaxed);
        });
        let started = pacer.is_running();
        let start = Instant::now();
        thread::sleep(Duration::from_millis(PACER_SAMPLE_MS));
        let count = ticks.load(Ordering::Relaxed);
        let elapsed = start.elapsed().as_secs_f64();
        let stop_start = Instant::now();
        pacer.stop();
        let stop_ms = stop_start.elapsed().as_millis();
        let (ratio, expected) = pacer_ratio(count, elapsed, hz);
        checks.check(
            log,
            &format!("pacer timer mode ({hz} Hz)"),
            started
                && expected > 0
                && (PACER_RATIO_MIN..=PACER_RATIO_MAX).contains(&ratio)
                && stop_ms < 100,
            format!(
                "hz={hz} ticks={count} expected≈{expected} |diff|={} elapsed={:.0}ms rate={:.1}Hz ratio={ratio:.3} gate=[{PACER_RATIO_MIN:.2},{PACER_RATIO_MAX:.2}] stop={stop_ms}ms",
                (count as i64 - expected as i64).abs(),
                elapsed * 1000.0,
                count as f64 / elapsed.max(0.0001),
            ),
        );
    }

    // Compositor cadence: only meaningful when DWM is actually composing. When
    // DwmFlush is unavailable the pacer falls back to its timer at the same
    // configured hz, so a cadence-only assertion would PASS without ever
    // composing (PS-5): skip that case, and require `is_compositor_active()`
    // for the sampled window otherwise.
    let comp_name = format!("pacer compositor mode ({primary_hz} Hz)");
    if compositor_throttled || !compositor_available {
        checks.skip(
            log,
            &comp_name,
            format!(
                "DWM composition unavailable/throttled (DwmFlush sample avg {dwm_desc}, available={compositor_available}); compositor cadence is not measurable and the pacer stays in timer fallback by design"
            ),
        );
        return;
    }
    let ticks = Arc::new(AtomicU32::new(0));
    let ticks_cb = Arc::clone(&ticks);
    let pacer = platform::spawn_pacer(
        platform::PacerMode::Compositor,
        primary_hz,
        None,
        None,
        move || {
            ticks_cb.fetch_add(1, Ordering::Relaxed);
        },
    );
    let started = pacer.is_running();
    // Warm-up: a compositor pacer that immediately fell back to the timer
    // reports is_compositor_active()=false; require it before and after the
    // sample so timer-fallback ticks cannot pass as compositor pacing.
    thread::sleep(Duration::from_millis(200));
    let compositor_start = pacer.is_compositor_active();
    let ticks_start = ticks.load(Ordering::Relaxed);
    let start = Instant::now();
    thread::sleep(Duration::from_millis(PACER_SAMPLE_MS));
    let count = ticks.load(Ordering::Relaxed).saturating_sub(ticks_start);
    let elapsed = start.elapsed().as_secs_f64();
    let compositor_end = pacer.is_compositor_active();
    let stop_start = Instant::now();
    pacer.stop();
    let stop_ms = stop_start.elapsed().as_millis();
    let (ratio, expected) = pacer_ratio(count, elapsed, primary_hz);
    checks.check(
        log,
        &comp_name,
        started
            && compositor_start
            && compositor_end
            && expected > 0
            && (PACER_RATIO_MIN..=PACER_RATIO_MAX).contains(&ratio)
            && stop_ms < 100,
        format!(
            "hz={primary_hz} ticks={count} expected≈{expected} |diff|={} elapsed={:.0}ms rate={:.1}Hz ratio={ratio:.3} gate=[{PACER_RATIO_MIN:.2},{PACER_RATIO_MAX:.2}] compositor_active={compositor_start}/{compositor_end} stop={stop_ms}ms",
            (count as i64 - expected as i64).abs(),
            elapsed * 1000.0,
            count as f64 / elapsed.max(0.0001),
        ),
    );
}

fn probe_pacer_gate(log: &mut Logger, checks: &mut Checks) {
    log.section("pacer idle gate");
    let primary_hz = platform::primary_refresh_hz();
    let dwm_avg_ms = dwm_flush_avg_ms();
    let compositor_throttled = dwm_avg_ms.map(|ms| ms > 40.0).unwrap_or(true);
    let compositor_available = if compositor_throttled {
        false
    } else {
        dwm_compositor_available()
    };
    let dwm_desc = dwm_avg_ms
        .map(|ms| format!("{ms:.1}ms"))
        .unwrap_or_else(|| "timeout/unknown".to_owned());
    log.line(format!(
        "pacer gate: DwmFlush sample avg={dwm_desc} compositor_throttled={compositor_throttled} compositor_available={compositor_available}"
    ));
    let cases: [(&str, platform::PacerMode, u32); 2] = [
        ("compositor", platform::PacerMode::Compositor, primary_hz),
        ("timer", platform::PacerMode::Timer, 60),
    ];
    for (label, mode, hz) in cases {
        let is_compositor = mode == platform::PacerMode::Compositor;
        if is_compositor && !compositor_available {
            // Without DWM composition the "compositor" pacer silently runs its
            // timer fallback; the gate invariants would then be timer-mode
            // results mislabelled as compositor (PS-5).
            checks.skip(
                log,
                &format!("pacer gate {label}: idle quiet, wake runs, stops quiet"),
                format!(
                    "DwmFlush unavailable/throttled (sample avg {dwm_desc}, available=false); a compositor pacer would run on its timer fallback, so the compositor gate check is skipped"
                ),
            );
            continue;
        }
        // When DWM composition is throttled (locked/idle desktop), the
        // compositor pacer can only tick at DWM's throttled cadence. Still
        // verify the gate invariants (idle quiet, wake produces ticks, goes
        // quiet after active=false, stop is prompt/bounded), but allow a
        // longer active window and fewer ticks.
        let throttled = is_compositor && compositor_throttled;
        let active_wait_ms: u64 = if throttled { 1200 } else { 350 };
        let min_active_ticks: u32 = if throttled { 2 } else { 3 };
        let stop_limit_ms: u128 = if throttled { 2600 } else { 100 };
        let active = Arc::new(AtomicBool::new(false));
        let Some(wake) = platform::PacerWake::new() else {
            checks.check(
                log,
                &format!("pacer gate {label} wake event"),
                false,
                "PacerWake::new failed".to_owned(),
            );
            continue;
        };
        let ticks = Arc::new(AtomicU32::new(0));
        let ticks_cb = Arc::clone(&ticks);
        let pacer = platform::spawn_pacer(
            mode,
            hz,
            Some(active.clone()),
            Some(wake.clone()),
            move || {
                ticks_cb.fetch_add(1, Ordering::Relaxed);
            },
        );
        let started = pacer.is_running();
        // Only a compositor pacer is expected to report compositor pacing; a
        // timer pacer always reports false.
        let compositor_start = !is_compositor || pacer.is_compositor_active();
        // Idle: nothing should tick (no DwmFlush / timer wakeups).
        thread::sleep(Duration::from_millis(350));
        let idle_ticks = ticks.load(Ordering::Relaxed);
        let idle_compositor = !is_compositor || pacer.is_compositor_active();
        // Start motion: signal active + wake; the pacer should run at ~hz.
        active.store(true, Ordering::Release);
        wake.signal();
        thread::sleep(Duration::from_millis(active_wait_ms));
        let active_ticks = ticks.load(Ordering::Relaxed);
        let active_compositor = !is_compositor || pacer.is_compositor_active();
        // Stop motion: the pacer should go quiet again after at most one frame.
        active.store(false, Ordering::Release);
        thread::sleep(Duration::from_millis(120));
        let after_stop = ticks.load(Ordering::Relaxed);
        thread::sleep(Duration::from_millis(350));
        let late = ticks.load(Ordering::Relaxed);
        let stop_start = Instant::now();
        pacer.stop();
        let stop_ms = stop_start.elapsed().as_millis();
        let compositor_ok = compositor_start && idle_compositor && active_compositor;
        checks.check(
            log,
            &format!("pacer gate {label}: idle quiet, wake runs, stops quiet"),
            started
                && idle_ticks == 0
                && active_ticks >= min_active_ticks
                && late == after_stop
                && stop_ms < stop_limit_ms
                && compositor_ok,
            format!(
                "hz={hz} started={started} throttled={throttled} idle_ticks={idle_ticks} active_ticks={active_ticks} (min {min_active_ticks}, active_wait={active_wait_ms}ms) after_stop={after_stop} late={late} stop={stop_ms}ms (limit {stop_limit_ms}ms) compositor_active={compositor_start}/{idle_compositor}/{active_compositor}"
            ),
        );
    }
}

/// How long the probe waits for a full `DwmFlush` sampling pass before treating
/// composition as throttled/unavailable. On a locked desktop each call took
/// ~264 ms in earlier measurements (4 samples > 1 s), and a display-off /
/// disconnected-RDP desktop can block indefinitely: the probe must skip, not
/// hang (the pacer's own stop is bounded for the same reason, PS-5).
const DWM_SAMPLE_TIMEOUT: Duration = Duration::from_millis(1000);
/// Per-call bound for the one-shot availability probe.
const DWM_AVAIL_TIMEOUT: Duration = Duration::from_millis(700);

/// Average `DwmFlush` latency over a few samples, or `None` when the sampling
/// pass did not finish within [`DWM_SAMPLE_TIMEOUT`] (locked/display-off/
/// disconnected-RDP desktop or a hung DWM). Sampling runs on a detached worker
/// so a stuck `DwmFlush` cannot block the probe; the worker is left to finish
/// (or die with the process) exactly like the pacer's bounded stop.
fn dwm_flush_avg_ms() -> Option<f64> {
    let (tx, rx) = std::sync::mpsc::channel::<f64>();
    thread::spawn(move || {
        const SAMPLES: u32 = 4;
        let mut total_us = 0u128;
        for _ in 0..SAMPLES {
            let start = Instant::now();
            // SAFETY: DwmFlush takes no arguments; a failure (DWM unavailable)
            // returns immediately and is reflected in the tiny average.
            let _ = unsafe { windows::Win32::Graphics::Dwm::DwmFlush() };
            total_us += start.elapsed().as_micros();
        }
        let _ = tx.send(total_us as f64 / SAMPLES as f64 / 1000.0);
    });
    rx.recv_timeout(DWM_SAMPLE_TIMEOUT).ok()
}

/// True when `DwmFlush` succeeds within [`DWM_AVAIL_TIMEOUT`]. Runs on a
/// detached worker so a hung `DwmFlush` (display off / disconnected RDP) times
/// out as "unavailable" instead of blocking the probe.
fn dwm_compositor_available() -> bool {
    let (tx, rx) = std::sync::mpsc::channel::<bool>();
    thread::spawn(move || {
        // SAFETY: DwmFlush takes no arguments.
        let ok = unsafe { windows::Win32::Graphics::Dwm::DwmFlush() }.is_ok();
        let _ = tx.send(ok);
    });
    rx.recv_timeout(DWM_AVAIL_TIMEOUT).unwrap_or(false)
}

/// Compositor fallback -> timer -> compositor retry.
///
/// DWM cannot be made unavailable on demand, so the pacer's test seam
/// (`SMOOTHSCROLL_TEST_FORCE_COMPOSITOR_FAIL_MS`, read once by the pacer
/// thread; see `pacer.rs`) makes `DwmFlush` count as failing for the first
/// 1200 ms. That drives two compositor errors -> timer fallback at
/// `refresh_hz`; the ~2 s retry (after the forced window) then sees a real
/// `DwmFlush` succeed and the pacer returns to compositor pacing. Idle gating
/// is checked before, during and after: the forced failure is never observed
/// while idle (no DwmFlush at all), and the pacer goes quiet again after
/// `active=false`.
fn probe_pacer_compositor_retry(log: &mut Logger, checks: &mut Checks) {
    log.section("pacer compositor fallback retry");
    const FORCE_FAIL_ENV: &str = "SMOOTHSCROLL_TEST_FORCE_COMPOSITOR_FAIL_MS";
    const FORCED_FAIL_MS: u64 = 1200;
    const NAME: &str =
        "pacer compositor fallback -> timer -> retry returns to compositor (idle-gated)";
    if !dwm_compositor_available() {
        checks.skip(
            log,
            NAME,
            "DwmFlush is unavailable on this desktop; compositor mode stays in timer fallback by design",
        );
        return;
    }
    let primary_hz = platform::primary_refresh_hz();
    std::env::set_var(FORCE_FAIL_ENV, FORCED_FAIL_MS.to_string());
    let active = Arc::new(AtomicBool::new(false));
    let Some(wake) = platform::PacerWake::new() else {
        std::env::remove_var(FORCE_FAIL_ENV);
        checks.check(log, NAME, false, "PacerWake::new failed".to_owned());
        return;
    };
    let ticks = Arc::new(AtomicU32::new(0));
    let ticks_cb = Arc::clone(&ticks);
    let pacer = platform::spawn_pacer(
        platform::PacerMode::Compositor,
        primary_hz,
        Some(active.clone()),
        Some(wake.clone()),
        move || {
            ticks_cb.fetch_add(1, Ordering::Relaxed);
        },
    );
    let started = pacer.is_running();
    let idle_compositor = pacer.is_compositor_active();
    // Idle: the forced failure must not trigger — the gate blocks before any
    // DwmFlush, so no ticks and the pacer stays in the compositor loop.
    thread::sleep(Duration::from_millis(350));
    let idle_ticks = ticks.load(Ordering::Relaxed);
    let idle_still_compositor = pacer.is_compositor_active();

    // Motion: two forced failures switch to timer fallback at ~refresh_hz.
    active.store(true, Ordering::Release);
    wake.signal();
    thread::sleep(Duration::from_millis(500));
    let fallback_ticks = ticks.load(Ordering::Relaxed);
    let in_fallback = !pacer.is_compositor_active();

    // Wait past the ~2 s retry: the forced-failure window has expired, so the
    // retry's real DwmFlush succeeds (allow ~0.3 s on a locked/idle desktop
    // where DWM throttles composition) and the pacer returns to compositor
    // pacing.
    thread::sleep(Duration::from_millis(2700));
    let after_retry_ticks = ticks.load(Ordering::Relaxed);
    let back_in_compositor = pacer.is_compositor_active();

    // Idle gating again in compositor mode: quiet after active=false.
    active.store(false, Ordering::Release);
    thread::sleep(Duration::from_millis(700));
    let after_idle = ticks.load(Ordering::Relaxed);
    thread::sleep(Duration::from_millis(350));
    let late = ticks.load(Ordering::Relaxed);

    let stop_start = Instant::now();
    pacer.stop();
    let stop_ms = stop_start.elapsed().as_millis();
    std::env::remove_var(FORCE_FAIL_ENV);

    // Timer fallback runs at `refresh_hz` for the ~0.5 s sample; require at
    // least half the expected frames (and >= 6) to allow scheduler jitter.
    let min_fallback_ticks = (((primary_hz as u64 * 500) / 1000) / 2).max(6) as u32;
    checks.check(
        log,
        NAME,
        started
            && idle_compositor
            && idle_still_compositor
            && idle_ticks == 0
            && in_fallback
            && fallback_ticks >= min_fallback_ticks
            && back_in_compositor
            && after_retry_ticks > fallback_ticks
            && late == after_idle
            && stop_ms < 500,
        format!(
            "hz={primary_hz} started={started} forced_fail_ms={FORCED_FAIL_MS} idle_ticks={idle_ticks} idle_compositor={idle_compositor}/{idle_still_compositor} fallback_ticks={fallback_ticks} (min {min_fallback_ticks}) in_fallback={in_fallback} after_retry_ticks={after_retry_ticks} back_in_compositor={back_in_compositor} after_idle={after_idle} late={late} stop={stop_ms}ms"
        ),
    );
}

// ---------------------------------------------------------------------------
// emit_wheel_post to a probe-owned window
// ---------------------------------------------------------------------------

static POST_COUNT: AtomicU32 = AtomicU32::new(0);
static POST_MSG: AtomicU32 = AtomicU32::new(0);
static POST_WPARAM: AtomicIsize = AtomicIsize::new(0);
static POST_LPARAM: AtomicIsize = AtomicIsize::new(0);

unsafe extern "system" fn post_target_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_MOUSEWHEEL || msg == WM_MOUSEHWHEEL {
        POST_COUNT.fetch_add(1, Ordering::SeqCst);
        POST_MSG.store(msg, Ordering::SeqCst);
        POST_WPARAM.store(wparam.0 as isize, Ordering::SeqCst);
        POST_LPARAM.store(lparam.0, Ordering::SeqCst);
        return LRESULT(0);
    }
    // SAFETY: default handling for all other messages.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

struct ProbeWindow {
    hwnd: HWND,
}

impl ProbeWindow {
    fn create(class: &str, wndproc: WNDPROC) -> Result<Self, String> {
        // SAFETY: class/window creation with valid static pointers; window is
        // destroyed in Drop.
        unsafe {
            let hmod =
                GetModuleHandleW(None).map_err(|e| format!("GetModuleHandleW: {}", e.message()))?;
            let hinst = windows::Win32::Foundation::HINSTANCE::from(hmod);
            let class_w = wide(class);
            let title_w = wide("SmoothScroll probe window");
            let wc = WNDCLASSEXW {
                cbSize: size_of::<WNDCLASSEXW>() as u32,
                lpfnWndProc: wndproc,
                hInstance: hinst,
                lpszClassName: PCWSTR(class_w.as_ptr()),
                ..Default::default()
            };
            if RegisterClassExW(&wc) == 0 {
                return Err(format!(
                    "RegisterClassExW failed: {}",
                    windows::Win32::Foundation::GetLastError().0
                ));
            }
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR(class_w.as_ptr()),
                PCWSTR(title_w.as_ptr()),
                WS_OVERLAPPED,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(hinst),
                None,
            )
            .map_err(|e| format!("CreateWindowExW: {}", e.message()))?;
            Ok(Self { hwnd })
        }
    }
}

impl Drop for ProbeWindow {
    fn drop(&mut self) {
        // SAFETY: window created in ProbeWindow::create; destroyed once.
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

fn pump_messages_for(dur: Duration) {
    let start = Instant::now();
    let mut msg = windows::Win32::UI::WindowsAndMessaging::MSG::default();
    // SAFETY: standard PeekMessage pump on the calling thread's queue.
    unsafe {
        while start.elapsed() < dur {
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            thread::sleep(Duration::from_millis(3));
        }
    }
}

fn probe_emit_wheel_post(log: &mut Logger, checks: &mut Checks) {
    log.section("emit_wheel_post");
    let window = match ProbeWindow::create("SmoothScrollProbePostTarget", Some(post_target_wndproc))
    {
        Ok(w) => w,
        Err(e) => {
            checks.check(log, "emit_wheel_post target window", false, e);
            return;
        }
    };
    let hwnd_isize = window.hwnd.0 as isize;

    // Vertical, negative delta.
    POST_COUNT.store(0, Ordering::SeqCst);
    let (cx, cy) = platform::cursor_position();
    let sent = platform::emit_wheel_post(hwnd_isize, Axis::Vertical, -120);
    pump_messages_for(Duration::from_millis(250));
    let count = POST_COUNT.load(Ordering::SeqCst);
    let msg = POST_MSG.load(Ordering::SeqCst);
    let wparam = POST_WPARAM.load(Ordering::SeqCst);
    let lparam = POST_LPARAM.load(Ordering::SeqCst) as u32;
    let delta = ((wparam >> 16) as i16) as i32;
    let px = (lparam & 0xFFFF) as u16 as i16 as i32;
    let py = ((lparam >> 16) & 0xFFFF) as u16 as i16 as i32;
    checks.check(
        log,
        "emit_wheel_post vertical",
        sent && count == 1 && msg == WM_MOUSEWHEEL && delta == -120 && px == cx && py == cy,
        format!("sent={sent} count={count} msg=0x{msg:X} delta={delta} pos=({px},{py}) cursor=({cx},{cy})"),
    );

    // Horizontal, positive delta.
    POST_COUNT.store(0, Ordering::SeqCst);
    let (cx2, cy2) = platform::cursor_position();
    let sent_h = platform::emit_wheel_post(hwnd_isize, Axis::Horizontal, 120);
    pump_messages_for(Duration::from_millis(250));
    let count_h = POST_COUNT.load(Ordering::SeqCst);
    let msg_h = POST_MSG.load(Ordering::SeqCst);
    let wparam_h = POST_WPARAM.load(Ordering::SeqCst);
    let lparam_h = POST_LPARAM.load(Ordering::SeqCst) as u32;
    let delta_h = ((wparam_h >> 16) as i16) as i32;
    let px2 = (lparam_h & 0xFFFF) as u16 as i16 as i32;
    let py2 = ((lparam_h >> 16) & 0xFFFF) as u16 as i16 as i32;
    checks.check(
        log,
        "emit_wheel_post horizontal",
        sent_h && count_h == 1 && msg_h == WM_MOUSEHWHEEL && delta_h == 120 && px2 == cx2 && py2 == cy2,
        format!("sent={sent_h} count={count_h} msg=0x{msg_h:X} delta={delta_h} pos=({px2},{py2}) cursor=({cx2},{cy2})"),
    );
    drop(window);
}

// ---------------------------------------------------------------------------
// Low-level hook + SendInput wheel emission
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct HookRecord {
    axis: Axis,
    delta: i32,
    x: i32,
    y: i32,
    injected: bool,
    extra_info: usize,
    target_pid: Option<u32>,
    target_process: Option<String>,
    device_key: Option<String>,
    touchpad: bool,
    time_ms: u64,
}

/// Wait for the next event carrying our `WHEEL_MARKER`; physical or foreign
/// injected events (e.g. another tool or the machine's real mouse/touchpad
/// being used concurrently) are moved to `foreign` and reported separately.
fn poll_hook_marker(
    seen: &Mutex<Vec<HookRecord>>,
    timeout: Duration,
    foreign: &mut Vec<HookRecord>,
) -> Option<HookRecord> {
    let start = Instant::now();
    loop {
        {
            let mut guard = seen.lock().unwrap_or_else(|e| e.into_inner());
            let mut i = 0;
            while i < guard.len() {
                if guard[i].injected && guard[i].extra_info == platform::WHEEL_MARKER {
                    return Some(guard.remove(i));
                }
                i += 1;
            }
            // No marker event yet: keep non-marker events aside for reporting.
            foreign.extend(guard.drain(..));
        }
        if start.elapsed() >= timeout {
            return None;
        }
        thread::sleep(Duration::from_millis(5));
    }
}

fn describe_hook_event(rec: &HookRecord) -> String {
    format!(
        "axis={:?} delta={} injected={} extra_info=0x{:X} marker={} target={:?} pos=({},{}) device_key={:?} touchpad={} time_ms={}",
        rec.axis,
        rec.delta,
        rec.injected,
        rec.extra_info,
        rec.extra_info == platform::WHEEL_MARKER,
        rec.target_pid.as_ref().map(|pid| format!("pid={pid} proc={:?}", rec.target_process)),
        rec.x,
        rec.y,
        rec.device_key,
        rec.touchpad,
        rec.time_ms
    )
}

fn probe_hook_and_emit(log: &mut Logger, checks: &mut Checks) {
    log.section("mouse hook + emit_wheel");
    let seen: Arc<Mutex<Vec<HookRecord>>> = Arc::new(Mutex::new(Vec::new()));
    let swallow = Arc::new(AtomicBool::new(false));
    let seen_cb = Arc::clone(&seen);
    let swallow_cb = Arc::clone(&swallow);

    // Callback telemetry must start at zero in this fresh process / before any
    // hook event (the probe has not installed a hook yet; no runtime is active).
    let slow_start = platform::hook_slow_callback_count();
    let max_start = platform::hook_max_callback_ms();
    checks.check(
        log,
        "hook callback telemetry starts at 0 (slow count / max ms)",
        slow_start == 0 && max_start == 0,
        format!("slow_count={slow_start} max_callback_ms={max_start}"),
    );

    let hook = match platform::spawn_mouse_hook(move |ev| {
        let rec = HookRecord {
            axis: ev.axis,
            delta: ev.delta,
            x: ev.x,
            y: ev.y,
            injected: ev.injected,
            extra_info: ev.extra_info,
            target_pid: ev.target.as_ref().map(|t| t.pid),
            target_process: ev.target.as_ref().map(|t| t.process_name.clone()),
            device_key: ev.device_key.as_deref().map(str::to_owned),
            touchpad: ev.touchpad_device,
            time_ms: ev.time_ms,
        };
        if let Ok(mut guard) = seen_cb.lock() {
            guard.push(rec);
        }
        // Swallow our own marker output only while `swallow` is armed; ordinary
        // physical events always pass through in the probe.
        swallow_cb.load(Ordering::SeqCst) && ev.injected && ev.extra_info == platform::WHEEL_MARKER
    }) {
        Ok(h) => h,
        Err(e) => {
            checks.check(log, "spawn_mouse_hook", false, format!("error: {e}"));
            return;
        }
    };
    log.line("hook: installed on dedicated thread (WH_MOUSE_LL + Raw Input sink)");
    thread::sleep(Duration::from_millis(300));
    let mut foreign: Vec<HookRecord> = Vec::new();

    // --- pass-through phase: callback returns false ----------------------------
    swallow.store(false, Ordering::SeqCst);
    let swallowed_before_up = platform::hook_swallowed_count();
    let activity_before_up = platform::hook_event_count();
    let t0 = Instant::now();
    let sent_v_up = platform::emit_wheel(Axis::Vertical, 120);
    let ev_v_up = poll_hook_marker(&seen, Duration::from_millis(2000), &mut foreign);
    let activity_after_up = platform::hook_event_count();
    let swallowed_after_up = platform::hook_swallowed_count();
    let latency_ms = t0.elapsed().as_millis();
    match &ev_v_up {
        Some(rec) => log.line(format!("hook event: {}", describe_hook_event(rec))),
        None => log.line("hook event: <none observed>"),
    }
    let ok_v_up = match &ev_v_up {
        Some(rec) => {
            rec.injected
                && rec.extra_info == platform::WHEEL_MARKER
                && rec.axis == Axis::Vertical
                && rec.delta == 120
                && rec.time_ms > 0
                // Fast path: our own marker frames skip target/device/modifier
                // resolution on the hook thread.
                && rec.target_pid.is_none()
                && rec.target_process.is_none()
                && rec.device_key.is_none()
                && !rec.touchpad
                // Health counter advances for every hook callback, including
                // our own (fast-path) marker frames.
                && activity_after_up > activity_before_up
                // The swallow counter must NOT advance while the callback
                // returns false: a hook that always swallows would otherwise
                // pass the arrival check.
                && swallowed_after_up == swallowed_before_up
        }
        None => false,
    };
    checks.check(
        log,
        "emit_wheel(Vertical,+120) -> hook sees injected marker, target skipped",
        sent_v_up && ok_v_up,
        format!(
            "sendinput={sent_v_up} observed={} latency={latency_ms}ms hook_events={activity_before_up}->{activity_after_up} swallowed={swallowed_before_up}->{swallowed_after_up} detail={}",
            ev_v_up.is_some(),
            ev_v_up.as_ref().map(describe_hook_event).unwrap_or_else(|| "<none>".to_owned())
        ),
    );

    // --- negative vertical delta -------------------------------------------------
    let swallowed_before_down = platform::hook_swallowed_count();
    let activity_before_down = platform::hook_event_count();
    let sent_v_down = platform::emit_wheel(Axis::Vertical, -120);
    let ev_v_down = poll_hook_marker(&seen, Duration::from_millis(2000), &mut foreign);
    let activity_after_down = platform::hook_event_count();
    let swallowed_after_down = platform::hook_swallowed_count();
    let ok_v_down = matches!(
        &ev_v_down,
        Some(rec) if rec.injected
            && rec.extra_info == platform::WHEEL_MARKER
            && rec.axis == Axis::Vertical
            && rec.delta == -120
            && rec.target_pid.is_none()
            && activity_after_down > activity_before_down
            && swallowed_after_down == swallowed_before_down
    );
    checks.check(
        log,
        "emit_wheel(Vertical,-120) sign preserved",
        sent_v_down && ok_v_down,
        format!(
            "sendinput={sent_v_down} hook_events={activity_before_down}->{activity_after_down} swallowed={swallowed_before_down}->{swallowed_after_down} detail={}",
            ev_v_down.as_ref().map(describe_hook_event).unwrap_or_else(|| "<none>".to_owned())
        ),
    );

    // --- swallow phase: callback returns true for our marker --------------------
    swallow.store(true, Ordering::SeqCst);
    let swallowed_before_h = platform::hook_swallowed_count();
    let activity_before_h = platform::hook_event_count();
    let sent_h = platform::emit_wheel(Axis::Horizontal, -120);
    let ev_h = poll_hook_marker(&seen, Duration::from_millis(2000), &mut foreign);
    let activity_after_h = platform::hook_event_count();
    let swallowed_after_h = platform::hook_swallowed_count();
    let ok_h = matches!(
        &ev_h,
        Some(rec) if rec.injected
            && rec.extra_info == platform::WHEEL_MARKER
            && rec.axis == Axis::Horizontal
            && rec.delta == -120
            && rec.target_pid.is_none()
            && activity_after_h > activity_before_h
            // The hook callback's `true` return must actually be honoured: the
            // platform's swallowed counter advances only when the hook returns
            // LRESULT(1) (so Windows does not deliver the original wheel to the
            // target). Without this assertion a hook that stopped swallowing
            // would still "observe" the marker and pass (PS-5).
            && swallowed_after_h > swallowed_before_h
    );
    checks.check(
        log,
        "emit_wheel(Horizontal,-120) + swallow return path",
        ok_h,
        format!(
            "sendinput={sent_h} event_seen={} hook_events={activity_before_h}->{activity_after_h} swallowed={swallowed_before_h}->{swallowed_after_h} (must increase) detail={}",
            ev_h.is_some(),
            ev_h.as_ref().map(describe_hook_event).unwrap_or_else(|| "<none>".to_owned())
        ),
    );
    swallow.store(false, Ordering::SeqCst);
    if !foreign.is_empty() {
        log.line(format!(
            "hook: ignored {} non-marker (physical/foreign) event(s) during the test, e.g. {}",
            foreign.len(),
            describe_hook_event(&foreign[0])
        ));
    }

    // --- activity counter: non-wheel mouse events count too -----------------------
    // The runtime uses `hook_event_count` to detect a silently removed hook:
    // "cursor moved but the count did not advance". Move the cursor 1 px and
    // immediately back (net position unchanged) and require the counter to
    // advance for the resulting non-wheel events.
    let before_move = platform::hook_event_count();
    let injected = jiggle_cursor_once();
    if !injected {
        checks.skip(
            log,
            "hook_event_count increments for non-wheel mouse events (cursor move)",
            format!(
                "SendInput(cursor move) inserted < 2 events (UIPI/elevated foreground?); cannot inject a non-wheel event to test the counter; before={before_move}"
            ),
        );
    } else {
        let move_start = Instant::now();
        let mut moved_count = before_move;
        while move_start.elapsed() < Duration::from_millis(1500) {
            moved_count = platform::hook_event_count();
            if moved_count >= before_move.saturating_add(2) {
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        checks.check(
            log,
            "hook_event_count increments for non-wheel mouse events (cursor move)",
            moved_count >= before_move.saturating_add(2),
            format!(
                "before={before_move} after={moved_count} (expected >= +2 from two 1px cursor moves; net position unchanged)"
            ),
        );
    }

    // --- hook liveness roundtrip: same-position marker move ----------------------
    // `probe_mouse_hook_alive` is a diagnostic helper; the runtime itself
    // detects a silently removed hook from physical Raw Input activity vs hook
    // callbacks and injects nothing while idle. The helper sends one absolute
    // same-position mouse move carrying WHEEL_MARKER: the cursor stays put, no
    // WM_MOUSEMOVE reaches the foreground window, and the hook swallows the
    // marker move before the callback while still advancing its event counter.
    // Verify that roundtrip, that no marker wheel is emitted (the old +/-1
    // wheel pair could drive fullscreen video volume), and that the callback
    // did no target/device work.
    while seen.lock().map(|mut g| g.drain(..).count()).unwrap_or(0) > 0 {}
    let before_alive = platform::hook_event_count();
    let alive_with_hook = platform::probe_mouse_hook_alive();
    let after_alive = platform::hook_event_count();
    thread::sleep(Duration::from_millis(80));
    let probe_records: Vec<HookRecord> = seen
        .lock()
        .map(|mut g| g.drain(..).collect())
        .unwrap_or_default();
    let no_marker_wheel = probe_records
        .iter()
        .all(|r| !(r.injected && r.extra_info == platform::WHEEL_MARKER));
    checks.check(
        log,
        "probe_mouse_hook_alive() true (same-position marker move; no wheel emitted; counter advances)",
        alive_with_hook && after_alive > before_alive && no_marker_wheel,
        format!(
            "alive={alive_with_hook} hook_events={before_alive}->{after_alive} marker_wheel_emitted={} callback_records={}",
            !no_marker_wheel,
            probe_records.len()
        ),
    );

    // Telemetry after the probe move: the marker fast path performs no target
    // resolution, so there must be no slow callbacks and the max callback time
    // stays well under the 50 ms threshold.
    let slow_after = platform::hook_slow_callback_count();
    let max_after = platform::hook_max_callback_ms();
    checks.check(
        log,
        "hook callback telemetry: no slow callbacks (<50ms) in probe, max recorded",
        slow_after == 0 && max_after < 50,
        format!(
            "slow_count={slow_after} max_callback_ms={max_after} (threshold 50ms; marker move fast path only)"
        ),
    );

    // --- stop latency / cleanup ---------------------------------------------------
    let t_stop = Instant::now();
    hook.stop();
    let stop_ms = t_stop.elapsed().as_millis();
    checks.check(
        log,
        "MouseHook::stop joins promptly and unhooks",
        stop_ms < 500,
        format!("stop={stop_ms}ms"),
    );

    // After unhook the liveness probe must report false: the same-position
    // marker move is still injected (the cursor does not move and no wheel
    // event is generated) but no hook callback runs, so the event counter does
    // not advance.
    let alive_without_hook = platform::probe_mouse_hook_alive();
    checks.check(
        log,
        "probe_mouse_hook_alive() false after hook stopped",
        !alive_without_hook,
        format!(
            "alive={alive_without_hook} hook_events={}",
            platform::hook_event_count()
        ),
    );

    // Re-install should work (single-active guard released after the join).
    let t_re = Instant::now();
    match platform::spawn_mouse_hook(|_| false) {
        Ok(h2) => {
            let re_alive = platform::probe_mouse_hook_alive();
            h2.stop();
            checks.check(
                log,
                "MouseHook re-install after stop",
                re_alive,
                format!(
                    "second install+stop ok in {}ms; liveness probe={re_alive}",
                    t_re.elapsed().as_millis()
                ),
            );
        }
        Err(e) => {
            checks.check(
                log,
                "MouseHook re-install after stop",
                false,
                format!("error: {e}"),
            );
        }
    }
}

// ---------------------------------------------------------------------------
// main
// ---------------------------------------------------------------------------

/// Exit code for a completed run: a failure always wins; otherwise skipped
/// checks make the run a non-pass (3) instead of a false green 0, because a
/// skipped check was not evaluated (DWM throttled, input blocked by UIPI, ...).
fn outcome(checks: &Checks) -> i32 {
    if checks.failed > 0 {
        1
    } else if checks.skipped > 0 {
        3
    } else {
        0
    }
}

fn run(log: &mut Logger, pacer_only: bool) -> i32 {
    let mut checks = Checks::new();
    log.line(format!(
        "platform_probe start: {} (pid {})",
        platform::local_date_string(),
        std::process::id()
    ));

    if pacer_only {
        probe_pacer(log, &mut checks);
        probe_pacer_gate(log, &mut checks);
        probe_pacer_compositor_retry(log, &mut checks);
        log.section("summary");
        log.line(format!(
            "checks: {} passed, {} failed, {} skipped",
            checks.passed, checks.failed, checks.skipped
        ));
        return outcome(&checks);
    }

    // The full probe registers a tray host / global hotkeys and injects real
    // input; running it while a SmoothScroll runtime is active would post
    // OpenSettings/tray-callback messages to the live tray host (same window
    // class), synthesize keystrokes/wheels on the desktop (captured by the
    // live hook), and start a second pacer. Refuse instead of disturbing the
    // running app — even when its tray failed or was torn down: the hook host
    // window and a runtime process-image scan detect that case too.
    // `--pacer-only` stays live-safe.
    if let Some(indicator) = running_runtime_indicator() {
        let msg = format!(
            "refusing to run the full probe: a SmoothScroll runtime is already running ({indicator}); \
             stop it first or run with --pacer-only"
        );
        log.line(&msg);
        eprintln!("platform_probe: {msg}");
        log.section("summary");
        log.line("checks: 0 passed, 0 failed, 0 skipped (refused: live runtime present)");
        return 2;
    }

    probe_env(log, &mut checks);
    probe_monitors(log, &mut checks);
    probe_apps(log, &mut checks);
    probe_input(log, &mut checks);
    probe_tray_and_single_instance(log, &mut checks);
    probe_hotkey(log, &mut checks);
    probe_pacer(log, &mut checks);
    probe_pacer_gate(log, &mut checks);
    probe_pacer_compositor_retry(log, &mut checks);
    probe_emit_wheel_post(log, &mut checks);
    probe_hook_and_emit(log, &mut checks);

    log.section("summary");
    log.line(format!(
        "checks: {} passed, {} failed, {} skipped",
        checks.passed, checks.failed, checks.skipped
    ));
    outcome(&checks)
}

const USAGE: &str = "\
usage: platform_probe [--log <path>] [--pacer-only]

On-Windows smoke test for the SmoothScroll platform layer. The full run
registers a tray host and global hotkeys and injects input, so it refuses
(exit 2) while a SmoothScroll runtime is running; --pacer-only is live-safe.

Options:
  --log <path>   also write the UTF-8 log to <path>
  --pacer-only   run only the pacer checks (timer 60/120/160/240 Hz, compositor,
                 idle-gate, fallback/retry)
  --help         show this help and exit

An option value that starts with '-' is rejected as a missing value (pass a
path that does not start with '-'; --log=<path> is also accepted for such
paths). An invalid/missing --log value or an unwritable --log file exits with
code 2 before any checks run; --help wins over malformed options.

Exit codes: 0 = every check passed; 1 = at least one check failed; 2 = usage
error, unwritable --log, or refused because a SmoothScroll runtime is running;
3 = no failures but at least one check was skipped (e.g. DWM throttled, input
blocked by UIPI), so the run was not fully evaluated.
";

struct ProbeArgs {
    log_path: Option<std::path::PathBuf>,
    pacer_only: bool,
    show_help: bool,
}

/// Parse the probe CLI. `--log` requires a non-empty value that is not another
/// option: any value starting with `-` (including single-dash options such as
/// `-h` and `-`) is rejected as a missing value; `--log=<path>` is also
/// accepted and is the way to pass a path that starts with `-`. Missing/empty
/// values are usage errors so a following mode flag can never be swallowed as
/// a path. Unknown arguments keep their historical warning-only behavior so
/// wrappers can pass extra flags. (`main` checks for `--help`/`-h` before
/// parsing so help always wins over a malformed option.)
fn parse_probe_args(args: &[String]) -> Result<ProbeArgs, String> {
    let mut parsed = ProbeArgs {
        log_path: None,
        pacer_only: false,
        show_help: false,
    };
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--log" => {
                let Some(value) = args.get(i + 1) else {
                    return Err(
                        "option '--log' requires a value (usage: platform_probe [--log <path>] [--pacer-only])"
                            .to_owned(),
                    );
                };
                if value.is_empty() {
                    return Err("option '--log' requires a non-empty value".to_owned());
                }
                if value.starts_with('-') {
                    return Err(format!(
                        "option '--log' requires a value, got option '{value}' (use --log=<path> if the path starts with '-')"
                    ));
                }
                parsed.log_path = Some(std::path::PathBuf::from(value));
                i += 2;
            }
            "--pacer-only" => {
                parsed.pacer_only = true;
                i += 1;
            }
            "--help" | "-h" => {
                parsed.show_help = true;
                i += 1;
            }
            other if other.starts_with("--log=") => {
                let value = &other["--log=".len()..];
                if value.is_empty() {
                    return Err("option '--log=' requires a non-empty value".to_owned());
                }
                parsed.log_path = Some(std::path::PathBuf::from(value));
                i += 1;
            }
            other => {
                eprintln!(
                    "platform_probe: ignoring unknown argument {other:?} (usage: platform_probe [--log <path>] [--pacer-only]; see --help)"
                );
                i += 1;
            }
        }
    }
    Ok(parsed)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // `--help` always wins, even next to malformed options: a user asking for
    // help must not get a usage error (or have `-h` swallowed as a --log value).
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print!("{USAGE}");
        return;
    }
    let parsed = match parse_probe_args(&args) {
        Ok(parsed) => parsed,
        Err(err) => {
            // Usage errors are reported to stderr and exit 2 before any checks
            // or log/tray/hotkey/input setup (same contract as the app CLI).
            eprintln!("platform_probe: {err}");
            std::process::exit(2);
        }
    };
    if parsed.show_help {
        print!("{USAGE}");
        return;
    }
    let file = match &parsed.log_path {
        Some(path) => match File::create(path) {
            Ok(f) => Some(f),
            Err(e) => {
                eprintln!(
                    "platform_probe: cannot create log file {}: {e} (refusing to run without the requested log)",
                    path.display()
                );
                std::process::exit(2);
            }
        },
        None => None,
    };
    let mut log = Logger { file };
    let code = run(&mut log, parsed.pacer_only);
    // 0 = every check passed, 1 = failure, 3 = no failures but skipped checks
    // (partial evaluation, not a pass); 2 is only returned by run()'s refusal.
    let result = match code {
        0 => "PASS",
        3 => "PARTIAL (skipped checks; not a full pass)",
        _ => "FAIL",
    };
    log.line(format!("RESULT: {result}"));

    // Give the OS a beat to release any just-posted messages/handles before exit.
    thread::sleep(Duration::from_millis(80));
    std::process::exit(code);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runtime_image_name_matching_is_exact_and_case_insensitive() {
        assert!(is_runtime_image_name("smoothscroll-app.exe"));
        assert!(is_runtime_image_name("SmoothScroll-Native.EXE"));
        assert!(is_runtime_image_name("SMOOTHSCROLL-APP.EXE"));
        assert!(!is_runtime_image_name("smoothscroll_app-0123abcd.exe"));
        assert!(!is_runtime_image_name("smoothscroll-app.exe.bak"));
        assert!(!is_runtime_image_name("smoothscroll-native"));
        assert!(!is_runtime_image_name("platform_probe.exe"));
        assert!(!is_runtime_image_name("notepad.exe"));
        assert!(!is_runtime_image_name(""));
    }

    #[test]
    fn current_probe_process_is_not_a_runtime_image() {
        let exe = std::env::current_exe().expect("current exe path");
        let name = exe
            .file_name()
            .and_then(|n| n.to_str())
            .expect("probe exe file name");
        assert!(
            !is_runtime_image_name(name),
            "probe image {name:?} must not be classified as a SmoothScroll runtime"
        );
    }

    #[test]
    fn usage_documents_guard_and_modes() {
        assert!(USAGE.contains("--pacer-only"));
        assert!(USAGE.contains("--log"));
        assert!(USAGE.contains("--help"));
        assert!(USAGE.contains("refuses"));
    }

    /// F-07: the runtime starts the hook host before the tray, so a live hook
    /// host window must be findable by the guard's class (and disappear after
    /// stop). This is the tray-less-runtime detection path.
    #[test]
    fn guard_detects_hook_host_window_without_tray() {
        // This is an isolation test: with a SmoothScroll runtime already
        // running (e.g. the installed app on the user's desktop) another
        // process legitimately owns the hook host window, so the "gone after
        // stop" half cannot be observed. Skip rather than fail the developer's
        // test run; `platform_probe` itself refuses to run in that state
        // (exit 2) unless `--pacer-only` is used.
        if find_window(HOOK_HOST_WINDOW_CLASS).is_some() {
            eprintln!(
                "skipping guard_detects_hook_host_window_without_tray: \
                 another SmoothScroll runtime already owns {HOOK_HOST_WINDOW_CLASS}"
            );
            return;
        }
        let hook = platform::spawn_mouse_hook(|_| false).expect("hook host for guard test");
        let found = find_window(HOOK_HOST_WINDOW_CLASS).is_some();
        let indicator = running_runtime_indicator();
        hook.stop();
        assert!(
            found,
            "hook host window class {HOOK_HOST_WINDOW_CLASS} must be found while the hook runs"
        );
        assert!(
            indicator.is_some(),
            "running_runtime_indicator must report the hook host window"
        );
        assert!(
            find_window(HOOK_HOST_WINDOW_CLASS).is_none(),
            "hook host window must be gone after stop"
        );
    }

    /// F-07 live check: a process whose image name is a runtime name must be
    /// reported by the guard's process scan even with no tray/hook window. The
    /// test copies its own test binary to a temp dir as `smoothscroll-app.exe`
    /// and runs this ignored helper (a bounded sleep) under that name, so no
    /// production runtime, config, tray or input is involved.
    #[test]
    fn guard_detects_runtime_image_process_live() {
        let exe = std::env::current_exe().expect("current test exe");
        let dir = std::env::temp_dir().join(format!(
            "smoothscroll-probe-guard-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("create temp dir");
        let fake = dir.join("smoothscroll-app.exe");
        std::fs::copy(&exe, &fake).expect("copy test exe under a runtime image name");
        let mut child = std::process::Command::new(&fake)
            .args([
                "--ignored",
                "--exact",
                "tests::guard_child_holds_sleeping_for_parent",
            ])
            .env("PLATFORM_PROBE_GUARD_HELPER_MS", "15000")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn renamed helper process");
        let child_pid = child.id();
        let mut detected = None;
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if let Some(entry) = running_runtime_processes()
                .into_iter()
                .find(|(pid, _)| *pid == child_pid)
            {
                detected = Some(entry);
                break;
            }
            if matches!(child.try_wait(), Ok(Some(_))) {
                break;
            }
            thread::sleep(Duration::from_millis(25));
        }
        let _ = child.kill();
        let _ = child.wait();
        let _ = std::fs::remove_dir_all(&dir);
        let (pid, name) =
            detected.expect("a running process named smoothscroll-app.exe must be detected");
        assert_eq!(pid, child_pid);
        assert!(is_runtime_image_name(&name), "unexpected name {name:?}");
    }

    #[test]
    #[ignore = "helper process for guard_detects_runtime_image_process_live (spawned with --ignored)"]
    fn guard_child_holds_sleeping_for_parent() {
        let ms = std::env::var("PLATFORM_PROBE_GUARD_HELPER_MS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(10_000);
        thread::sleep(Duration::from_millis(ms));
    }

    #[test]
    fn parse_probe_args_is_strict_about_log_values_and_help() {
        let args = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        // `--log` missing / empty / option-like values — including the
        // single-dash `-h` and `-` — are usage errors, never a filename and
        // never a swallowed mode flag.
        for bad in [
            vec!["--log"],
            vec!["--log", ""],
            vec!["--log", "--pacer-only"],
            vec!["--log", "--help"],
            vec!["--log", "-h"],
            vec!["--log", "-"],
            vec!["--log="],
        ] {
            assert!(
                parse_probe_args(&args(&bad)).is_err(),
                "{bad:?} must be rejected as a usage error"
            );
        }
        // `--log=<path>` is the explicit form and keeps a leading `-`.
        let parsed =
            parse_probe_args(&args(&["--log=-weird.log", "--pacer-only"])).expect("--log= form");
        assert_eq!(
            parsed.log_path,
            Some(std::path::PathBuf::from("-weird.log"))
        );
        assert!(parsed.pacer_only);
        // Plain path, flags and unknown arguments (warning-only).
        let parsed = parse_probe_args(&args(&["--log", "probe.log"])).expect("plain path");
        assert_eq!(parsed.log_path, Some(std::path::PathBuf::from("probe.log")));
        assert!(!parsed.pacer_only && !parsed.show_help);
        let parsed =
            parse_probe_args(&args(&["--pacer-only", "--bogus", "--help"])).expect("flags");
        assert!(parsed.pacer_only && parsed.show_help);
    }

    #[test]
    fn pacer_cadence_gate_tracks_the_p2_1_bias() {
        let gate = |ratio: f64| (PACER_RATIO_MIN..=PACER_RATIO_MAX).contains(&ratio);
        // |ratio-1| <= 0.03 exactly.
        assert!(gate(0.97) && gate(1.0) && gate(1.03));
        assert!(!gate(0.969) && !gate(0.96) && !gate(1.031));
        // The old gate accepted 29 ticks in 500 ms at 60 Hz (58.0 Hz, ratio
        // 0.97) and even 40 Hz; a 2 s sample at 59.5 Hz (119/2 s = 0.992) is
        // inside the new gate, 58 Hz over 2 s (116 ticks = 0.967) is not.
        let (old_ratio, _) = pacer_ratio(29, 0.501, 60);
        assert!(
            old_ratio < PACER_RATIO_MIN,
            "old 29/501 ms sample ratio {old_ratio} must fail the tightened gate"
        );
        let (boundary_ratio, expected) = pacer_ratio(116, 2.0, 60);
        assert!(!gate(boundary_ratio) && expected == 120);
        let (new_ratio, expected) = pacer_ratio(119, 2.0, 60);
        assert!(gate(new_ratio) && expected == 120);
        // 160 Hz over 2 s: 320 ticks accepted; 300 ticks (150 Hz) rejected.
        assert!(gate(pacer_ratio(320, 2.0, 160).0));
        assert!(!gate(pacer_ratio(300, 2.0, 160).0));
    }

    #[test]
    fn hotkey_in_use_error_requires_the_already_registered_failure() {
        assert!(is_hotkey_in_use_error(
            "failed to register hotkey 'X': 热键已注册。 (0x80070581)"
        ));
        assert!(is_hotkey_in_use_error(
            "failed to register hotkey 'X': hotkey already registered"
        ));
        assert!(!is_hotkey_in_use_error(
            "failed to register hotkey 'X': 参数错误。 (0x80070057)"
        ));
        assert!(!is_hotkey_in_use_error(
            "invalid hotkey accelerator 'NotAKey'"
        ));
    }

    #[test]
    fn click_delay_and_slow_double_click_formulas_match_tray_policy() {
        // Mirrors tray::left_click_delay_for (PS-3): DCT <= 5000 must stay below
        // the single-click timer; the old 2000 ms clamp broke this for DCT>1985.
        assert_eq!(expected_click_delay_ms(500), 515);
        assert_eq!(expected_click_delay_ms(900), 915);
        assert_eq!(expected_click_delay_ms(2500), 2515);
        assert_eq!(expected_click_delay_ms(5000), 5015);
        assert_eq!(expected_click_delay_ms(6500), 6015);
        assert_eq!(expected_click_delay_ms(0), 515);
        assert_eq!(expected_click_delay_ms(100), 215);
        for dct in [500u32, 900, 1985, 2000, 2165, 2500, 3000, 5000] {
            let click_delay = expected_click_delay_ms(dct);
            let second = slow_double_click_delay_ms(dct);
            assert!(
                click_delay > dct,
                "dct={dct}: click delay {click_delay} must exceed the system DCT"
            );
            assert!(
                second < click_delay,
                "dct={dct}: second click at {second} would not precede the timer at {click_delay}"
            );
            assert!(
                click_delay - second >= 250,
                "dct={dct}: second click at {second} needs >=250 ms margin before the timer at {click_delay}"
            );
            assert!(
                second <= dct,
                "dct={dct}: second click at {second} must stay inside the double-click window"
            );
            // The second click is after the old hardcoded 250 ms window.
            assert!(
                second >= 250,
                "dct={dct}: second click at {second} must be >250 ms"
            );
        }
        // Small DCTs cannot host a >250 ms second click before the timer; only
        // the ordering invariants matter there.
        for dct in [320u32, 350] {
            let click_delay = expected_click_delay_ms(dct);
            let second = slow_double_click_delay_ms(dct);
            assert!(click_delay > dct && second < click_delay && click_delay - second >= 250);
            assert!(second <= dct);
        }
    }

    #[test]
    fn exit_code_distinguishes_pass_partial_and_fail() {
        let mut checks = Checks::new();
        assert_eq!(outcome(&checks), 0, "no failures and no skips -> 0");
        checks.passed = 56;
        assert_eq!(outcome(&checks), 0);
        checks.skipped = 1;
        assert_eq!(outcome(&checks), 3, "a skipped check is not a full pass");
        checks.failed = 1;
        assert_eq!(outcome(&checks), 1, "a failure wins over skips");
    }

    #[test]
    fn hotkey_delivery_check_skips_blocked_sendinput_and_fails_structurally() {
        let mut log = Logger { file: None };
        let blocked = InjectionReport {
            inserted: 0,
            expected: 8,
        };
        // Registration half failed -> honest FAIL, even when input was blocked.
        let mut checks = Checks::new();
        hotkey_delivery_check(
            &mut log,
            &mut checks,
            "structural fail",
            false,
            "reg failed",
            &blocked,
            false,
        );
        assert_eq!((checks.passed, checks.failed, checks.skipped), (0, 1, 0));
        // Registration ok but SendInput blocked (UIPI / elevated foreground) ->
        // SKIP with the injected count, never a fake hotkey FAIL (PS-2).
        let mut checks = Checks::new();
        hotkey_delivery_check(
            &mut log,
            &mut checks,
            "blocked injection",
            true,
            "reg ok",
            &blocked,
            false,
        );
        assert_eq!((checks.passed, checks.failed, checks.skipped), (0, 0, 1));
        // Partially inserted chord is also "blocked", not a hotkey failure.
        let partial = InjectionReport {
            inserted: 3,
            expected: 8,
        };
        let mut checks = Checks::new();
        hotkey_delivery_check(
            &mut log,
            &mut checks,
            "partial injection",
            true,
            "reg ok",
            &partial,
            false,
        );
        assert_eq!((checks.passed, checks.failed, checks.skipped), (0, 0, 1));
        // All events inserted -> the real delivery assertion decides.
        let complete = InjectionReport {
            inserted: 8,
            expected: 8,
        };
        let mut checks = Checks::new();
        hotkey_delivery_check(
            &mut log,
            &mut checks,
            "delivered",
            true,
            "reg ok",
            &complete,
            true,
        );
        assert_eq!((checks.passed, checks.failed, checks.skipped), (1, 0, 0));
        let mut checks = Checks::new();
        hotkey_delivery_check(
            &mut log,
            &mut checks,
            "missed",
            true,
            "reg ok",
            &complete,
            false,
        );
        assert_eq!((checks.passed, checks.failed, checks.skipped), (0, 1, 0));
        // An unknown/empty accelerator report (0/0) is not "complete" -> skip.
        let empty = InjectionReport {
            inserted: 0,
            expected: 0,
        };
        assert!(!empty.complete());
        let mut checks = Checks::new();
        hotkey_delivery_check(
            &mut log,
            &mut checks,
            "empty accel",
            true,
            "reg ok",
            &empty,
            false,
        );
        assert_eq!((checks.passed, checks.failed, checks.skipped), (0, 0, 1));
    }
}
