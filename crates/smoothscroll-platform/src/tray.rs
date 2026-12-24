//! Notification-area icon on a dedicated thread.
//!
//! The tray host is a hidden top-level window whose class is
//! [`crate::TRAY_WINDOW_CLASS`] (or `SmoothScrollTrayHostNative_<instance>` for
//! a per-config-dir instance, see [`spawn_tray_with_cookie_and_instance`]); the
//! class is how a second instance / the UI child finds the running app
//! (`FindWindowW` + `TRAY_SHOW_SETTINGS_MESSAGE`).
//!
//! Classic (non-`NOTIFYICON_VERSION_4`) callback messages are handled:
//! * `WM_LBUTTONUP` arms a timer sized to the system double-click time
//!   (`GetDoubleClickTime` + margin); `WM_TIMER` emits `LeftClick`.
//! * `WM_LBUTTONDBLCLK` cancels the timer, emits `LeftDoubleClick` and ignores
//!   the trailing `WM_LBUTTONUP` that Windows sends after a double click.
//! * `WM_RBUTTONUP` emits `RightClick { x, y }` from `GetCursorPos`.
//!   Callbacks are accepted only when `wParam` equals this launch's random
//!   icon id (see [`crate::TrayIcon::icon_id`]); other ids are ignored.
//! * `TaskbarCreated` (Explorer restart) re-adds the icon.
//! * `TRAY_SHOW_SETTINGS_MESSAGE` emits `OpenSettings`; `TRAY_QUIT_MESSAGE`
//!   emits `Quit`. Both are accepted only when `wParam` equals the per-launch
//!   cookie passed to [`spawn_tray_with_cookie_and_instance`]. A mismatched
//!   cookie is ignored silently — a forged `Quit`/`OpenSettings` post from
//!   another process needs the per-launch cookie.
//! * System notifications (best-effort WTS registration + default broadcast
//!   messages): `WM_WTSSESSION_CHANGE` unlock → `SessionUnlocked`;
//!   `WM_DISPLAYCHANGE` → `DisplayChanged`; `WM_POWERBROADCAST` resume
//!   (`PBT_APMRESUMEAUTOMATIC` / `PBT_APMRESUMESUSPEND`) → `SystemResume`.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use windows::core::{BOOL, PCSTR, PCWSTR};
use windows::Win32::Foundation::{
    FreeLibrary, HINSTANCE, HMODULE, HWND, LPARAM, LRESULT, POINT, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateDIBSection, DeleteObject, GetDC, ReleaseDC, BITMAPINFO, BITMAPINFOHEADER,
    BI_RGB, DIB_RGB_COLORS, HBITMAP, HGDIOBJ,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress, LoadLibraryW};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime;
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyWindow,
    DispatchMessageW, GetCursorPos, GetMessageW, KillTimer, LoadIconW, PostMessageW,
    PostThreadMessageW, RegisterWindowMessageW, SetTimer, TranslateMessage, HICON, ICONINFO,
    IDI_APPLICATION, MSG, PBT_APMRESUMEAUTOMATIC, PBT_APMRESUMESUSPEND, WINDOW_EX_STYLE, WM_APP,
    WM_CLOSE, WM_DESTROY, WM_DISPLAYCHANGE, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP,
    WM_NCDESTROY, WM_NULL, WM_POWERBROADCAST, WM_QUIT, WM_RBUTTONUP, WM_SYSCOMMAND, WM_TIMER,
    WM_WTSSESSION_CHANGE, WNDCLASSEXW, WS_OVERLAPPED, WTS_SESSION_UNLOCK,
};

use crate::classify::{random_icon_id, window_class};
use crate::util::{
    init_dpi_awareness, lock, register_window_class, wide, win32_error_text, StopEvent,
};
use crate::{TrayEvent, TrayIcon};

/// Callback message for the classic tray notifications (WM_APP + 0x53).
const TRAY_CALLBACK_MESSAGE: u32 = WM_APP + 0x53;
/// Internal: `set_tooltip` posts this to the tray thread.
const TRAY_TOOLTIP_MESSAGE: u32 = WM_APP + 0x52;
/// Per-launch random non-zero timer id for the deferred single-click timer.
/// `WM_TIMER` (0x0113, below `WM_USER`) passes the UIPI filter regardless of
/// the sender, so a fixed id would let any process toggle smoothing with
/// `PostMessage(hwnd, WM_TIMER, 1, 0)`; the random id is never published.
fn random_left_click_timer_id() -> usize {
    (random_icon_id() as usize % 0x7fff_fffe) + 1
}
/// Used only if `GetDoubleClickTime` ever reports 0 (it does not in practice).
const DEFAULT_DOUBLE_CLICK_MS: u32 = 500;
const MIN_LEFT_CLICK_DELAY_MS: u32 = 200;
const MAX_LEFT_CLICK_DELAY_MS: u32 = 2000;
/// Extra margin beyond the system double-click time so the shell's
/// `WM_LBUTTONDBLCLK` always reaches us before the single-click timer fires.
const LEFT_CLICK_MARGIN_MS: u32 = 15;
/// `NOTIFY_FOR_THIS_SESSION` for `WTSRegisterSessionNotification`.
const WTS_NOTIFY_FOR_THIS_SESSION: u32 = 0;

type WtsRegisterSessionFn = unsafe extern "system" fn(HWND, u32) -> i32;
type WtsUnregisterSessionFn = unsafe extern "system" fn(HWND) -> i32;

/// Resolve an export from a dynamically loaded `wtsapi32.dll`; `None` when the
/// DLL or export is unavailable. Caller must `FreeLibrary` the returned module
/// after calling the function.
fn wts_load_proc(name: &[u8]) -> Option<(HMODULE, unsafe extern "system" fn() -> isize)> {
    // SAFETY: the DLL name is NUL-terminated and the returned module stays
    // loaded until the caller frees it; the proc pointer is used only while the
    // module is loaded.
    unsafe {
        let dll = wide("wtsapi32.dll");
        let module = LoadLibraryW(PCWSTR(dll.as_ptr())).ok()?;
        if module.0.is_null() {
            return None;
        }
        match GetProcAddress(module, PCSTR(name.as_ptr())) {
            Some(proc) => Some((module, proc)),
            None => {
                let _ = FreeLibrary(module);
                None
            }
        }
    }
}

/// Best-effort `WTSRegisterSessionNotification(hwnd, NOTIFY_FOR_THIS_SESSION)`.
///
/// `wtsapi32.dll` is loaded dynamically (no link-time dependency): if it or the
/// export is unavailable, unlock notifications simply never arrive while
/// everything else works. Returns true when registration succeeded.
fn wts_register_session_notification(hwnd: HWND) -> bool {
    // SAFETY: the resolved export has the documented signature and the module
    // is kept loaded across the call (the registration is kernel-side).
    unsafe {
        let Some((module, proc)) = wts_load_proc(b"WTSRegisterSessionNotification\0") else {
            return false;
        };
        let register: WtsRegisterSessionFn = std::mem::transmute(proc);
        let ok = register(hwnd, WTS_NOTIFY_FOR_THIS_SESSION) != 0;
        let _ = FreeLibrary(module);
        ok
    }
}

/// Best-effort `WTSUnRegisterSessionNotification(hwnd)` (mirrors registration).
fn wts_unregister_session_notification(hwnd: HWND) {
    // SAFETY: same contract as `wts_register_session_notification`.
    unsafe {
        let Some((module, proc)) = wts_load_proc(b"WTSUnRegisterSessionNotification\0") else {
            return;
        };
        let unregister: WtsUnregisterSessionFn = std::mem::transmute(proc);
        let _ = unregister(hwnd);
        let _ = FreeLibrary(module);
    }
}

/// Delay before a single left click is emitted as `LeftClick`.
///
/// Must exceed the system double-click time (`GetDoubleClickTime`, 500 ms by
/// default): with a hardcoded 250 ms a double-click whose second click lands
/// 250-500 ms after the first emitted `LeftClick` (toggling smoothing) and then
/// `LeftDoubleClick` (opening settings).
fn left_click_delay_ms() -> u32 {
    // SAFETY: GetDoubleClickTime takes no arguments and cannot fail.
    let dct = unsafe { GetDoubleClickTime() };
    let base = if dct == 0 {
        DEFAULT_DOUBLE_CLICK_MS
    } else {
        dct.clamp(MIN_LEFT_CLICK_DELAY_MS, MAX_LEFT_CLICK_DELAY_MS)
    };
    base.saturating_add(LEFT_CLICK_MARGIN_MS)
}

// ---------------------------------------------------------------------------
// Thread-local state for the tray window proc (runs on the tray thread)
// ---------------------------------------------------------------------------

struct TrayState {
    hwnd: HWND,
    icon: HICON,
    icon_owned: bool,
    /// Per-launch random icon id: `NOTIFYICONDATA.uID` and the value classic
    /// tray callbacks must carry in `wParam`.
    icon_id: u32,
    events: Sender<TrayEvent>,
    /// Shared latest tooltip text (updated by `TrayIcon::set_tooltip`).
    tooltips: Arc<Mutex<String>>,
    taskbar_created_msg: u32,
    /// Per-launch cookie that `TRAY_SHOW_SETTINGS_MESSAGE` / `TRAY_QUIT_MESSAGE`
    /// must carry in `wParam`.
    cookie: u64,
    /// True when `WTSRegisterSessionNotification` succeeded (unregister on teardown).
    wts_registered: bool,
    /// Per-launch random timer id for the deferred single-click `LeftClick`.
    left_click_timer_id: usize,
    /// True only between a successful `SetTimer` arm and its fire/cancel; a
    /// forged `WM_TIMER` with the right id (and without an armed click) is
    /// ignored.
    left_click_timer_armed: bool,
    /// True after `WM_LBUTTONDBLCLK` so the trailing `WM_LBUTTONUP` is ignored.
    ignore_next_lbuttonup: bool,
    /// Duplicate-broadcast guard: `(payload, received_at)` for the last
    /// display/session/power broadcast. A same-payload storm faster than
    /// [`BROADCAST_DUPLICATE_WINDOW`] is coalesced (a forged posted broadcast
    /// cannot force unbounded refresh work); distinct payloads such as
    /// `PBT_APMRESUMEAUTOMATIC` + `PBT_APMRESUMESUSPEND` are still delivered.
    last_display_event: Option<(usize, Instant)>,
    last_session_event: Option<(usize, Instant)>,
    last_power_event: Option<(usize, Instant)>,
}

thread_local! {
    static TRAY_STATE: RefCell<Option<TrayState>> = const { RefCell::new(None) };
    /// True only while this thread is tearing down its own tray host window:
    /// lets the real `WM_NCDESTROY` reach `DefWindowProcW` while a forged
    /// posted `WM_NCDESTROY` is ignored.
    static TRAY_HOST_TEARDOWN: Cell<bool> = const { Cell::new(false) };
}

/// Destroy the tray host window on the tray thread; marks teardown so the
/// resulting `WM_NCDESTROY` gets normal default handling.
fn destroy_tray_window(hwnd: HWND) {
    TRAY_HOST_TEARDOWN.with(|flag| flag.set(true));
    // SAFETY: our own host window created on this thread.
    let _ = unsafe { DestroyWindow(hwnd) };
    TRAY_HOST_TEARDOWN.with(|flag| flag.set(false));
}

// ---------------------------------------------------------------------------
// NOTIFYICONDATAW helpers
// ---------------------------------------------------------------------------

fn set_tip_field(nid: &mut NOTIFYICONDATAW, tip: &str) {
    nid.szTip = [0u16; 128];
    let mut chars: Vec<u16> = tip.encode_utf16().take(127).collect();
    chars.push(0);
    let n = chars.len().min(nid.szTip.len());
    nid.szTip[..n].copy_from_slice(&chars[..n]);
    // Guarantee NUL termination even if the caller passed a 128-char string.
    nid.szTip[nid.szTip.len() - 1] = 0;
}

fn make_nid(hwnd: HWND, icon: HICON, tip: &str, icon_id: u32) -> NOTIFYICONDATAW {
    let mut nid = NOTIFYICONDATAW::default();
    nid.cbSize = size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = icon_id;
    let mut flags = NIF_MESSAGE | NIF_TIP;
    if !icon.0.is_null() {
        flags |= NIF_ICON;
    }
    nid.uFlags = flags;
    nid.uCallbackMessage = TRAY_CALLBACK_MESSAGE;
    nid.hIcon = icon;
    set_tip_field(&mut nid, tip);
    nid
}

fn notify_icon_add(hwnd: HWND, icon: HICON, tip: &str, icon_id: u32) -> Result<(), String> {
    let nid = make_nid(hwnd, icon, tip, icon_id);
    // SAFETY: `nid` is a fully initialised NOTIFYICONDATAW (cbSize set).
    let ok = unsafe { Shell_NotifyIconW(NIM_ADD, &nid) }.as_bool();
    if ok {
        return Ok(());
    }
    // SAFETY: GetLastError has no preconditions; value is only formatted.
    let code = unsafe { windows::Win32::Foundation::GetLastError() };
    if code.0 == 0 {
        Err("Shell_NotifyIconW(NIM_ADD) returned FALSE".to_owned())
    } else {
        Err(format!(
            "Shell_NotifyIconW(NIM_ADD) failed: {}",
            win32_error_text(code.0)
        ))
    }
}

fn notify_icon_modify_tip(hwnd: HWND, icon: HICON, tip: &str, icon_id: u32) {
    let mut nid = make_nid(hwnd, icon, tip, icon_id);
    nid.uFlags = NIF_TIP;
    nid.hIcon = HICON(ptr::null_mut());
    nid.uCallbackMessage = 0;
    // SAFETY: valid NOTIFYICONDATAW for an existing hwnd/uID.
    unsafe {
        let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
    }
}

fn destroy_tray_state(state: TrayState) {
    // SAFETY: state is owned by the tray thread; handles are valid until closed.
    unsafe {
        let _ = KillTimer(Some(state.hwnd), state.left_click_timer_id);
        if state.wts_registered {
            wts_unregister_session_notification(state.hwnd);
        }
        let tip = lock(&state.tooltips).clone();
        let nid = make_nid(state.hwnd, state.icon, &tip, state.icon_id);
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
        destroy_tray_window(state.hwnd);
        if state.icon_owned {
            let _ = DestroyIcon(state.icon);
        }
    }
}

// ---------------------------------------------------------------------------
// Icon creation
// ---------------------------------------------------------------------------

/// Build an HICON from straight-alpha RGBA pixels via a 32-bpp top-down DIB
/// (premultiplied BGRA) + 1-bpp mask, using `CreateIconIndirect`.
fn icon_from_rgba(rgba: &[u8], size: u32) -> Option<HICON> {
    let s = size as usize;
    if s == 0 || s > 256 || rgba.len() < s * s * 4 {
        return None;
    }
    // SAFETY: GDI objects created here are deleted on every path; `bits` points
    // to the DIB section's pixels for s*s*4 bytes while `color` is alive.
    unsafe {
        let hdc = GetDC(None);
        let hdc_opt = if hdc.0.is_null() { None } else { Some(hdc) };
        let mut bmi = BITMAPINFO::default();
        bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = s as i32;
        bmi.bmiHeader.biHeight = -(s as i32); // top-down
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB.0;

        let mut bits: *mut c_void = ptr::null_mut();
        let color: HBITMAP =
            match CreateDIBSection(hdc_opt, &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(b) if !b.0.is_null() && !bits.is_null() => b,
                _ => {
                    if let Some(hdc) = hdc_opt {
                        let _ = ReleaseDC(None, hdc);
                    }
                    return None;
                }
            };

        // 32-bpp icons use premultiplied alpha; the mask is all-zero (opaque)
        // because the alpha channel carries transparency.
        let dst = std::slice::from_raw_parts_mut(bits as *mut u8, s * s * 4);
        for i in 0..s * s {
            let r = rgba[i * 4] as u32;
            let g = rgba[i * 4 + 1] as u32;
            let b = rgba[i * 4 + 2] as u32;
            let a = rgba[i * 4 + 3] as u32;
            let pr = (r * a + 127) / 255;
            let pg = (g * a + 127) / 255;
            let pb = (b * a + 127) / 255;
            dst[i * 4] = pb as u8;
            dst[i * 4 + 1] = pg as u8;
            dst[i * 4 + 2] = pr as u8;
            dst[i * 4 + 3] = a as u8;
        }

        // 1-bpp mask with all bits zero: opaque (the alpha channel in the color
        // bitmap carries transparency). Initialise the bits explicitly so the
        // mask never depends on uninitialised GDI memory.
        let mask_stride = ((s + 31) / 32) * 4;
        let mask_bits = vec![0u8; mask_stride * s];
        let mask = CreateBitmap(
            s as i32,
            s as i32,
            1,
            1,
            Some(mask_bits.as_ptr() as *const c_void),
        );
        if mask.0.is_null() {
            let _ = DeleteObject(HGDIOBJ(color.0));
            if let Some(hdc) = hdc_opt {
                let _ = ReleaseDC(None, hdc);
            }
            return None;
        }

        let info = ICONINFO {
            fIcon: BOOL(1),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask,
            hbmColor: color,
        };
        let icon = CreateIconIndirect(&info);

        // CreateIconIndirect copies the bitmaps; the source bitmaps can go.
        let _ = DeleteObject(HGDIOBJ(color.0));
        let _ = DeleteObject(HGDIOBJ(mask.0));
        if let Some(hdc) = hdc_opt {
            let _ = ReleaseDC(None, hdc);
        }
        match icon {
            Ok(h) if !h.0.is_null() => Some(h),
            _ => None,
        }
    }
}

/// RGBA icon, or the stock application icon as a fallback. Returns
/// `(icon, owned)` where `owned` means we must `DestroyIcon` it.
fn create_tray_icon(rgba: &[u8], size: u32) -> (HICON, bool) {
    if let Some(icon) = icon_from_rgba(rgba, size) {
        return (icon, true);
    }
    // SAFETY: stock icon lookup; a shared icon must not be destroyed.
    match unsafe { LoadIconW(None, IDI_APPLICATION) } {
        Ok(icon) if !icon.0.is_null() => (icon, false),
        _ => (HICON(ptr::null_mut()), false),
    }
}

// ---------------------------------------------------------------------------
// Tray window proc
// ---------------------------------------------------------------------------

/// Best-effort event send from the tray thread (receiver gone = ignored).
fn send_tray_event(event: TrayEvent) {
    let _ = TRAY_STATE.with(|cell| {
        if let Some(state) = cell.borrow().as_ref() {
            let _ = state.events.send(event);
        }
    });
    crate::signal_main_wake();
}

/// Minimum spacing between two broadcasts of the same kind with the same
/// payload that both produce a tray event.
const BROADCAST_DUPLICATE_WINDOW: Duration = Duration::from_millis(150);

/// Coalesce duplicate `WM_DISPLAYCHANGE`/`WM_WTSSESSION_CHANGE`/
/// `WM_POWERBROADCAST` broadcasts: `kind` selects the slot (0 display,
/// 1 session, 2 power), `payload` is the distinguishing wParam (0 for
/// display). A repeated identical payload inside the window is ignored.
fn broadcast_event_allowed(kind: u8, payload: usize, now: Instant) -> bool {
    TRAY_STATE.with(|cell| {
        let mut guard = cell.borrow_mut();
        let Some(state) = guard.as_mut() else {
            return false;
        };
        let slot = match kind {
            0 => &mut state.last_display_event,
            1 => &mut state.last_session_event,
            _ => &mut state.last_power_event,
        };
        if slot.is_some_and(|(last_payload, at)| {
            last_payload == payload && now.duration_since(at) < BROADCAST_DUPLICATE_WINDOW
        }) {
            return false;
        }
        *slot = Some((payload, now));
        true
    })
}

/// `catch_unwind` wrapper: a panic inside the tray window proc must never unwind
/// across the FFI boundary (it would abort the process).
unsafe extern "system" fn tray_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        tray_wndproc_inner(hwnd, msg, wparam, lparam)
    })) {
        Ok(result) => result,
        // SAFETY: default handling for a message whose handler panicked.
        Err(_) => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn tray_wndproc_inner(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        crate::TRAY_SHOW_SETTINGS_MESSAGE => {
            TRAY_STATE.with(|cell| {
                if let Some(state) = cell.borrow().as_ref() {
                    // Cookie check: ignore forged/stale messages with a
                    // different (or missing) cookie.
                    if wparam.0 as u64 == state.cookie {
                        let _ = state.events.send(TrayEvent::OpenSettings);
                        crate::signal_main_wake();
                    }
                }
            });
            return LRESULT(0);
        }
        crate::TRAY_QUIT_MESSAGE => {
            TRAY_STATE.with(|cell| {
                if let Some(state) = cell.borrow().as_ref() {
                    if wparam.0 as u64 == state.cookie {
                        let _ = state.events.send(TrayEvent::Quit);
                        crate::signal_main_wake();
                    }
                }
            });
            return LRESULT(0);
        }
        TRAY_TOOLTIP_MESSAGE => {
            // Copy what we need out of the shared state, then call the shell
            // without holding the RefCell borrow.
            let payload = TRAY_STATE.with(|cell| {
                cell.borrow().as_ref().map(|state| {
                    (
                        state.hwnd,
                        state.icon,
                        state.icon_id,
                        lock(&state.tooltips).clone(),
                    )
                })
            });
            if let Some((state_hwnd, icon, icon_id, tip)) = payload {
                notify_icon_modify_tip(state_hwnd, icon, &tip, icon_id);
            }
            return LRESULT(0);
        }
        WM_TIMER => {
            // Only our own armed random single-click timer may emit LeftClick:
            // `wParam` must equal this launch's id and the timer must have been
            // armed by a genuine icon-id-gated `WM_LBUTTONUP`.
            let payload = TRAY_STATE.with(|cell| {
                let mut guard = cell.borrow_mut();
                let state = guard.as_mut()?;
                if wparam.0 != state.left_click_timer_id || !state.left_click_timer_armed {
                    return None;
                }
                state.left_click_timer_armed = false;
                Some((state.hwnd, state.events.clone()))
            });
            if let Some((state_hwnd, events)) = payload {
                // SAFETY: best-effort timer cleanup; no pointers.
                unsafe {
                    let _ = KillTimer(Some(state_hwnd), wparam.0);
                }
                let _ = events.send(TrayEvent::LeftClick);
                crate::signal_main_wake();
            }
            return LRESULT(0);
        }
        WM_CLOSE | WM_DESTROY | WM_QUIT | WM_SYSCOMMAND => {
            // All below WM_USER (pass UIPI): a posted copy from another process
            // must never tear down the tray icon or alter the hidden host. Stop
            // is driven only by the host's stop event.
            return LRESULT(0);
        }
        WM_NCDESTROY => {
            if !TRAY_HOST_TEARDOWN.with(|flag| flag.get()) {
                return LRESULT(0);
            }
        }
        // Session unlock (requires the best-effort WTS registration done when
        // the tray starts; a post with the unlock code is still honoured).
        WM_WTSSESSION_CHANGE => {
            if wparam.0 as u32 == WTS_SESSION_UNLOCK
                && broadcast_event_allowed(1, wparam.0, Instant::now())
            {
                send_tray_event(TrayEvent::SessionUnlocked);
            }
            return LRESULT(0);
        }
        // Display mode/resolution/DPI/monitor topology changed.
        WM_DISPLAYCHANGE => {
            if broadcast_event_allowed(0, 0, Instant::now()) {
                send_tray_event(TrayEvent::DisplayChanged);
            }
            return LRESULT(0);
        }
        // Resume from sleep/hibernate: PBT_APMRESUMEAUTOMATIC (0x12) or
        // PBT_APMRESUMESUSPEND (0x7). Other power events (suspend etc.) are
        // left to the default handler and emit nothing.
        WM_POWERBROADCAST => {
            let event = wparam.0 as u32;
            if (event == PBT_APMRESUMEAUTOMATIC || event == PBT_APMRESUMESUSPEND)
                && broadcast_event_allowed(2, wparam.0, Instant::now())
            {
                send_tray_event(TrayEvent::SystemResume);
                // Returning TRUE tells the system the app handled the resume.
                return LRESULT(1);
            }
            // SAFETY: default handler for non-resume power broadcasts.
            return unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) };
        }
        _ => {}
    }

    // Explorer restarted: re-add the icon (NIM_ADD, or NIM_MODIFY when the shell
    // still has an entry). Read shared state, then call the shell outside the
    // RefCell borrow so a re-entrant message cannot panic on a double borrow.
    let taskbar = TRAY_STATE.with(|cell| {
        let guard = cell.borrow();
        guard.as_ref().and_then(|state| {
            (state.taskbar_created_msg != 0 && msg == state.taskbar_created_msg).then(|| {
                (
                    state.hwnd,
                    state.icon,
                    state.icon_id,
                    lock(&state.tooltips).clone(),
                )
            })
        })
    });
    if let Some((state_hwnd, icon, icon_id, tip)) = taskbar {
        let nid = make_nid(state_hwnd, icon, &tip, icon_id);
        // SAFETY: valid NOTIFYICONDATAW tied to this thread's window.
        unsafe {
            if !Shell_NotifyIconW(NIM_ADD, &nid).as_bool() {
                let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
            }
        }
        return LRESULT(0);
    }

    if msg == TRAY_CALLBACK_MESSAGE {
        let mouse_msg = (lparam.0 as u32) & 0xFFFF;
        let handled = TRAY_STATE.with(|cell| {
            let mut guard = cell.borrow_mut();
            let state = guard.as_mut()?;
            // Classic tray callbacks carry the icon's `uID` in `wParam`; ignore
            // messages for any other id (a forged post or a stale/recycled id).
            if wparam.0 as u32 != state.icon_id {
                return Some(LRESULT(0));
            }
            match mouse_msg {
                WM_LBUTTONDOWN => {
                    // A fresh click resets any pending double-click suppression.
                    state.ignore_next_lbuttonup = false;
                }
                WM_LBUTTONUP => {
                    if state.ignore_next_lbuttonup {
                        state.ignore_next_lbuttonup = false;
                    } else {
                        // SAFETY: best-effort timer on our own window; the
                        // WM_TIMER handler emits LeftClick after the delay. Only
                        // a successfully armed timer may fire LeftClick.
                        let armed = unsafe {
                            let _ = KillTimer(Some(state.hwnd), state.left_click_timer_id);
                            SetTimer(
                                Some(state.hwnd),
                                state.left_click_timer_id,
                                left_click_delay_ms(),
                                None,
                            ) != 0
                        };
                        state.left_click_timer_armed = armed;
                    }
                }
                WM_LBUTTONDBLCLK => {
                    state.ignore_next_lbuttonup = true;
                    state.left_click_timer_armed = false;
                    // SAFETY: cancel the pending single-click timer.
                    unsafe {
                        let _ = KillTimer(Some(state.hwnd), state.left_click_timer_id);
                    }
                    let _ = state.events.send(TrayEvent::LeftDoubleClick);
                    crate::signal_main_wake();
                }
                WM_RBUTTONUP => {
                    let mut pt = POINT::default();
                    // SAFETY: valid POINT out-parameter.
                    unsafe {
                        let _ = GetCursorPos(&mut pt);
                    }
                    let _ = state
                        .events
                        .send(TrayEvent::RightClick { x: pt.x, y: pt.y });
                    crate::signal_main_wake();
                }
                _ => {}
            }
            Some(LRESULT(0))
        });
        return match handled {
            Some(result) => result,
            // SAFETY: default window proc when the tray state is not ready.
            None => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        };
    }

    // SAFETY: default window proc handles everything else (including creation
    // messages; lifecycle/command messages were rejected above).
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

// ---------------------------------------------------------------------------
// Tray thread
// ---------------------------------------------------------------------------

fn run_tray_thread(
    icon_rgba: Vec<u8>,
    size: u32,
    tooltips: Arc<Mutex<String>>,
    events: Sender<TrayEvent>,
    cookie: u64,
    icon_id: u32,
    class_name: String,
    ready_tx: mpsc::Sender<Result<(u32, isize), String>>,
    stop_event: Arc<StopEvent>,
) {
    init_dpi_awareness();
    // SAFETY: all Win32 resources created here are released on every exit path
    // (NIM_ADD failure, parent-gone, or normal thread shutdown).
    unsafe {
        let hmod = match GetModuleHandleW(None) {
            Ok(h) => h,
            Err(e) => {
                let _ = ready_tx.send(Err(format!("GetModuleHandleW failed: {}", e.message())));
                crate::signal_main_wake();
                return;
            }
        };
        let hinst = HINSTANCE::from(hmod);

        let class_w = wide(&class_name);
        let title_w = wide("SmoothScroll");
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(tray_wndproc),
            hInstance: hinst,
            lpszClassName: PCWSTR(class_w.as_ptr()),
            ..Default::default()
        };
        if let Err(e) = register_window_class(&wc) {
            let _ = ready_tx.send(Err(e));
            crate::signal_main_wake();
            return;
        }
        let hwnd = match CreateWindowExW(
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
        ) {
            Ok(h) if !h.0.is_null() => h,
            Ok(_) => {
                let _ =
                    ready_tx.send(Err("CreateWindowExW returned NULL for tray host".to_owned()));
                crate::signal_main_wake();
                return;
            }
            Err(e) => {
                let _ = ready_tx.send(Err(format!(
                    "CreateWindowExW(tray host) failed: {}",
                    e.message()
                )));
                crate::signal_main_wake();
                return;
            }
        };

        let (icon, icon_owned) = create_tray_icon(&icon_rgba, size);
        let initial_tip = lock(&tooltips).clone();
        if let Err(e) = notify_icon_add(hwnd, icon, &initial_tip, icon_id) {
            if icon_owned {
                let _ = DestroyIcon(icon);
            }
            destroy_tray_window(hwnd);
            let _ = ready_tx.send(Err(e));
            crate::signal_main_wake();
            return;
        }

        // Session unlock notifications are best-effort: wtsapi32 is loaded
        // dynamically; if registration fails, unlock events just never arrive.
        let wts_registered = wts_register_session_notification(hwnd);

        let tb_w = wide("TaskbarCreated");
        let taskbar_created_msg = RegisterWindowMessageW(PCWSTR(tb_w.as_ptr()));

        let thread_id = GetCurrentThreadId();
        TRAY_STATE.with(|cell| {
            *cell.borrow_mut() = Some(TrayState {
                hwnd,
                icon,
                icon_owned,
                icon_id,
                events,
                tooltips,
                taskbar_created_msg,
                cookie,
                wts_registered,
                left_click_timer_id: random_left_click_timer_id(),
                left_click_timer_armed: false,
                ignore_next_lbuttonup: false,
                last_display_event: None,
                last_session_event: None,
                last_power_event: None,
            });
        });

        if ready_tx.send(Ok((thread_id, hwnd.0 as isize))).is_err() {
            // Parent disappeared during startup: clean up immediately.
            let state = TRAY_STATE.with(|cell| cell.borrow_mut().take());
            if let Some(state) = state {
                destroy_tray_state(state);
            }
            return;
        }
        crate::signal_main_wake();

        let mut msg = MSG::default();
        loop {
            if stop_event.is_signaled() {
                break;
            }
            let ret = GetMessageW(&mut msg, None, 0, 0);
            if ret.0 == -1 {
                break;
            }
            if ret.0 == 0 {
                // A retrieved WM_QUIT (thread-queue or window-targeted, possibly
                // forged via PostThreadMessage/PostMessage) must not end the
                // loop: only our stop event does. Continue pumping.
                if stop_event.is_signaled() {
                    break;
                }
                continue;
            }
            // Thread-queued messages (forged PostThreadMessage, stop wake-up)
            // have no window; never dispatch them to a window procedure.
            if msg.hwnd.0.is_null() {
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let state = TRAY_STATE.with(|cell| cell.borrow_mut().take());
        if let Some(state) = state {
            destroy_tray_state(state);
        }
    }
}

// ---------------------------------------------------------------------------
// Public entry points (delegated from lib.rs)
// ---------------------------------------------------------------------------

/// Create the notification-area icon on a dedicated thread for a specific
/// instance, with a per-launch cookie and a random per-launch icon id.
///
/// `instance` selects the hidden tray host window class: empty uses the default
/// [`crate::TRAY_WINDOW_CLASS`], otherwise `SmoothScrollTrayHostNative_<instance>`
/// (sanitized to ASCII alphanumeric/`_`/`-`, max 64 chars). This isolates
/// signal lookups between runtimes that use different config directories.
/// `cookie` gates `TRAY_SHOW_SETTINGS_MESSAGE`/`TRAY_QUIT_MESSAGE`; the random
/// icon id gates tray callbacks and is
/// available via [`crate::TrayIcon::icon_id`].
pub fn spawn_tray_with_cookie_and_instance(
    icon_rgba: Vec<u8>,
    size: u32,
    tooltip: &str,
    cookie: u64,
    instance: &str,
) -> Result<(TrayIcon, Receiver<TrayEvent>), String> {
    let class_name = window_class(instance);
    let icon_id = random_icon_id();
    let shared_tooltip = Arc::new(Mutex::new(tooltip.to_owned()));
    let shared_thread = shared_tooltip.clone();
    let stop_event = Arc::new(StopEvent::new()?);
    let thread_stop = Arc::clone(&stop_event);
    let (ready_tx, ready_rx) = mpsc::channel::<Result<(u32, isize), String>>();
    let (event_tx, event_rx) = mpsc::channel::<TrayEvent>();

    let join = thread::Builder::new()
        .name("smoothscroll-tray".to_owned())
        .spawn(move || {
            run_tray_thread(
                icon_rgba,
                size,
                shared_thread,
                event_tx,
                cookie,
                icon_id,
                class_name,
                ready_tx,
                thread_stop,
            );
        })
        .map_err(|e| format!("failed to spawn tray thread: {e}"))?;

    match ready_rx.recv() {
        Ok(Ok((thread_id, hwnd))) => Ok((
            TrayIcon {
                hwnd,
                thread_id,
                icon_id,
                shared: shared_tooltip,
                stop_event,
                join: Some(join),
            },
            event_rx,
        )),
        Ok(Err(e)) => {
            let _ = join.join();
            Err(e)
        }
        Err(_) => {
            let _ = join.join();
            Err("tray thread exited before reporting readiness".to_owned())
        }
    }
}

/// Update the tooltip: store it in the shared slot, then ask the tray thread to
/// call `Shell_NotifyIconW(NIM_MODIFY)`. Best-effort (no error channel by API).
pub(crate) fn set_tray_tooltip(icon: &TrayIcon, tooltip: &str) {
    {
        let mut guard = lock(&icon.shared);
        *guard = tooltip.to_owned();
    }
    if icon.hwnd != 0 {
        // SAFETY: posting an internal WM_APP message; no pointers cross threads
        // (the text travels through `icon.shared`).
        let _ = unsafe {
            PostMessageW(
                Some(HWND(icon.hwnd as *mut c_void)),
                TRAY_TOOLTIP_MESSAGE,
                WPARAM(0),
                LPARAM(0),
            )
        };
    }
}

/// Signal the tray thread's stop event, wake its message loop and join it; the
/// thread deletes the icon, destroys its window and frees the icon. Idempotent;
/// never relies on `WM_QUIT`.
pub(crate) fn stop_tray(icon: &mut TrayIcon) {
    if let Some(join) = icon.join.take() {
        icon.stop_event.signal();
        if icon.thread_id != 0 {
            // SAFETY: benign thread-queue wake-up so a blocked GetMessageW
            // returns; the loop's only stop condition is the stop event.
            // Failure means the thread already exited.
            let _ = unsafe { PostThreadMessageW(icon.thread_id, WM_NULL, WPARAM(0), LPARAM(0)) };
        }
        let _ = join.join();
        icon.thread_id = 0;
        icon.hwnd = 0;
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        stop_tray(self);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, IsWindow};

    #[test]
    fn random_click_timer_ids_are_nonzero_and_vary() {
        let ids: std::collections::HashSet<usize> =
            (0..64).map(|_| random_left_click_timer_id()).collect();
        assert!(ids.iter().all(|id| *id >= 1));
        assert!(ids.len() > 1, "per-launch timer ids must vary");
    }

    #[test]
    fn forged_lifecycle_messages_do_not_stop_tray_host() {
        let instance = format!("test{:x}{:x}", std::process::id(), random_icon_id());
        let cookie: u64 = 0x5343_0000_0000_0000 ^ ((std::process::id() as u64) << 8) ^ 0x5A5A;
        let icon_rgba = vec![0u8; 32 * 32 * 4];
        let (icon, rx) = match spawn_tray_with_cookie_and_instance(
            icon_rgba,
            32,
            "tray host test",
            cookie,
            &instance,
        ) {
            Ok(pair) => pair,
            Err(e) => panic!("tray host must start for the hardening test: {e}"),
        };
        let hwnd = HWND(icon.hwnd as *mut c_void);
        let thread_id = icon.thread_id;
        assert_ne!(thread_id, 0, "tray thread id must be reported");
        assert_ne!(icon.hwnd, 0, "tray host hwnd must be reported");
        // SAFETY: plain window query on a handle created by this test.
        assert!(unsafe { IsWindow(Some(hwnd)) }.as_bool());

        // Forged thread-queue WM_QUIT plus window-targeted WM_QUIT/WM_CLOSE/
        // WM_DESTROY and a command message must not terminate the tray thread
        // or destroy its host window.
        // SAFETY: plain Post* calls with handles created by this test.
        unsafe {
            let _ = PostThreadMessageW(thread_id, WM_QUIT, WPARAM(0), LPARAM(0));
            let _ = PostThreadMessageW(thread_id, WM_CLOSE, WPARAM(0), LPARAM(0));
            let _ = PostThreadMessageW(thread_id, WM_DESTROY, WPARAM(0), LPARAM(0));
            let _ = PostThreadMessageW(thread_id, WM_SYSCOMMAND, WPARAM(0xF120), LPARAM(0));
            let _ = PostMessageW(Some(hwnd), WM_QUIT, WPARAM(0), LPARAM(0));
            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
            let _ = PostMessageW(Some(hwnd), WM_DESTROY, WPARAM(0), LPARAM(0));
            let _ = PostMessageW(Some(hwnd), WM_NCDESTROY, WPARAM(0), LPARAM(0));
            let _ = PostMessageW(Some(hwnd), WM_SYSCOMMAND, WPARAM(0xF120), LPARAM(0));
        }
        thread::sleep(Duration::from_millis(80));

        // SAFETY: plain window/thread queries on handles created by this test.
        assert!(
            unsafe { IsWindow(Some(hwnd)) }.as_bool(),
            "forged WM_CLOSE/WM_DESTROY/WM_NCDESTROY must not destroy the tray host"
        );
        assert!(
            unsafe { PostThreadMessageW(thread_id, WM_NULL, WPARAM(0), LPARAM(0)) }.is_ok(),
            "tray thread must still be alive and pumping messages"
        );
        // A forged WM_TIMER (the old fixed id 1, or any unarmed timer) must not
        // emit LeftClick; only an icon-id-gated LBUTTONUP arms the random timer.
        // SAFETY: plain PostMessageW to our own host window.
        let _ = unsafe { PostMessageW(Some(hwnd), WM_TIMER, WPARAM(1), LPARAM(0)) };
        assert!(
            rx.recv_timeout(Duration::from_millis(120)).is_err(),
            "forged/unarmed WM_TIMER must not emit LeftClick"
        );
        // The host is still functional: a correctly cookie-gated request is
        // processed and delivered through its event channel.
        // SAFETY: plain PostMessageW with the spawn-time cookie.
        let posted = unsafe {
            PostMessageW(
                Some(hwnd),
                crate::TRAY_SHOW_SETTINGS_MESSAGE,
                WPARAM(cookie as usize),
                LPARAM(0),
            )
        }
        .is_ok();
        assert!(posted, "cookie-gated OpenSettings post must succeed");
        match rx.recv_timeout(Duration::from_secs(2)) {
            Ok(TrayEvent::OpenSettings) => {}
            other => panic!("tray host must stay functional after forged messages, got {other:?}"),
        }

        // Normal stop still works: icon removed, window destroyed, thread joined.
        let t0 = Instant::now();
        icon.stop();
        assert!(
            t0.elapsed() < Duration::from_secs(2),
            "tray stop took {:?}",
            t0.elapsed()
        );
        // SAFETY: plain window/thread queries after stop.
        assert!(
            !unsafe { IsWindow(Some(hwnd)) }.as_bool(),
            "stop must destroy the tray host window"
        );
        assert!(
            unsafe { PostThreadMessageW(thread_id, WM_NULL, WPARAM(0), LPARAM(0)) }.is_err(),
            "tray thread must have exited after stop"
        );
        let class_w = wide(&window_class(&instance));
        assert!(
            unsafe { FindWindowW(PCWSTR(class_w.as_ptr()), PCWSTR::null()) }.is_err(),
            "instance tray window class must not be findable after stop"
        );
    }
}
