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
//! * Broadcast refresh events (`WM_WTSSESSION_CHANGE` unlock, `WM_DISPLAYCHANGE`,
//!   `WM_POWERBROADCAST` resume) are coalesced **by kind only** with a per-kind
//!   cooldown (see [`crate::BroadcastCoalescer`]): both resume power payloads
//!   are one class and alternating/forged payloads cannot bypass the window.
//! * If the `TaskbarCreated` re-add fails (`NIM_ADD` and `NIM_MODIFY` both fail),
//!   the message loop ends unexpectedly (`GetMessageW` error), or the host
//!   thread panics outside the wndproc guard, the host emits
//!   [`TrayEvent::TrayLost`] so the runtime can replace it.
//! * `TRAY_TOOLTIP_MESSAGE` is accepted only when `wParam` equals this launch's
//!   random icon id (`set_tray_tooltip` posts it); forged tooltip posts are
//!   ignored without a `Shell_NotifyIcon(NIM_MODIFY)` call. `TaskbarCreated`
//!   re-adds are rate-limited to one attempt per [`TASKBAR_READD_COOLDOWN`] so
//!   forged broadcasts cannot force repeated shell calls.
//! * The readiness handshake and `stop()` are bounded: a tray thread blocked in
//!   a synchronous shell call cannot stall runtime startup or shutdown (the
//!   host is detached and cleans up after itself when its send/join is gone).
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
use crate::{BroadcastCoalescer, BroadcastKind, TrayEvent, TrayIcon};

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
/// Windows' own maximum double-click time (`SPI_SETDOUBLECLICKTIME` accepts
/// 1..=5000 ms). The single-click delay must stay above the *real* system DCT
/// so a slow double-click is never reported as a single click first.
const MAX_SYSTEM_DOUBLE_CLICK_MS: u32 = 5000;
/// Upper bound for the sampled delay: deliberately above the Windows DCT
/// ceiling so `delay > dct` holds for every system setting. The old 2000 ms cap
/// broke that invariant for DCT > 1985 ms: a 2500 ms double-click emitted
/// `LeftClick` at 2015 ms (toggling smoothing) and then `LeftDoubleClick`
/// (opening settings). `SetTimer` accepts any `u32` millisecond value.
const MAX_LEFT_CLICK_DELAY_MS: u32 = 6000;
/// Extra margin beyond the system double-click time so the shell's
/// `WM_LBUTTONDBLCLK` always reaches us before the single-click timer fires.
const LEFT_CLICK_MARGIN_MS: u32 = 15;
const _: () = assert!(MAX_LEFT_CLICK_DELAY_MS > MAX_SYSTEM_DOUBLE_CLICK_MS);
/// `NOTIFY_FOR_THIS_SESSION` for `WTSRegisterSessionNotification`.
const WTS_NOTIFY_FOR_THIS_SESSION: u32 = 0;
/// How long `spawn_tray_with_cookie_and_instance` waits for the tray thread to
/// report readiness (window + icon + WTS registration). `Shell_NotifyIconW` is a
/// synchronous shell call and can take seconds when the taskbar/Explorer is
/// busy; the handshake is bounded so a slow shell cannot stall runtime startup
/// or the main loop. On timeout the tray thread is detached and cleans up
/// itself when its ready send finds the receiver gone, or when the spawner's
/// readiness ack never arrives (see [`TRAY_READY_ACK_TIMEOUT`]).
const TRAY_READY_TIMEOUT: Duration = Duration::from_millis(1500);
/// How long the tray thread waits for the spawner's readiness ack after its
/// ready `send` succeeds. The spawner signals `ready_ack` only when it returns
/// the `TrayIcon` to the runtime; on a ready-timeout / receiver-gone race the
/// ack is never signaled and the thread cleans up instead of entering the
/// message loop with an unowned window/icon (which would otherwise leave an
/// orphan host until the process exits while the runtime's 5 s retry installs
/// a second icon).
const TRAY_READY_ACK_TIMEOUT: Duration = Duration::from_millis(500);
/// How long the spawner waits for the tray thread to confirm it observed the
/// ready ack and is entering its message loop (or for `done_event` when it
/// cleaned up instead). Prevents returning a `TrayIcon` whose host already
/// exited during the handshake.
const TRAY_ACK_CONFIRM_TIMEOUT: Duration = Duration::from_millis(1500);
/// Upper bound for `stop_tray`'s wait for the tray thread to finish cleanup.
/// The tray wndproc/cleanup performs synchronous `Shell_NotifyIconW` calls; if
/// the shell is unresponsive the thread is detached instead of hanging shutdown
/// (the detached thread's random icon id means it can never delete a newer
/// tray host's icon, and it removes its own window if the shell recovers).
const TRAY_STOP_TIMEOUT: Duration = Duration::from_millis(1500);
/// Poll interval while `stop_tray` waits for the tray thread's done event.
const TRAY_STOP_POLL: Duration = Duration::from_millis(2);
/// Minimum spacing between two accepted `TaskbarCreated` re-add attempts.
/// `TaskbarCreated` is a registered message (`0xC000..=0xFFFF`, below no UIPI
/// block for same-integrity senders), so a forged/repeated broadcast must not
/// force a `Shell_NotifyIcon` call per message.
const TASKBAR_READD_COOLDOWN: Duration = Duration::from_millis(1000);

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
///
/// `left_click_delay_for` is the pure policy: clamp the sampled DCT to
/// `[MIN_LEFT_CLICK_DELAY_MS, MAX_LEFT_CLICK_DELAY_MS]` (6000 > Windows' 5000 ms
/// ceiling, so a slow double-click never fires the single-click timer first)
/// and add [`LEFT_CLICK_MARGIN_MS`]. The probe mirrors this formula to derive
/// its expected timings (`expected_click_delay_ms` in
/// `crates/smoothscroll-probe/src/main.rs`).
fn left_click_delay_for(dct: u32) -> u32 {
    let base = if dct == 0 {
        DEFAULT_DOUBLE_CLICK_MS
    } else {
        dct.clamp(MIN_LEFT_CLICK_DELAY_MS, MAX_LEFT_CLICK_DELAY_MS)
    };
    base.saturating_add(LEFT_CLICK_MARGIN_MS)
}

/// Test seam: shorten the single-click timer delay in tests. Never compiled
/// into non-test builds.
#[cfg(test)]
static FORCE_LEFT_CLICK_DELAY_MS: std::sync::atomic::AtomicU32 =
    std::sync::atomic::AtomicU32::new(0);

fn left_click_delay_ms() -> u32 {
    #[cfg(test)]
    {
        let forced = FORCE_LEFT_CLICK_DELAY_MS.load(std::sync::atomic::Ordering::SeqCst);
        if forced > 0 {
            return forced;
        }
    }
    // SAFETY: GetDoubleClickTime takes no arguments and cannot fail.
    let dct = unsafe { GetDoubleClickTime() };
    left_click_delay_for(dct)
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
    /// Last accepted `TaskbarCreated` re-add attempt (kind cooldown; forged
    /// repeats inside [`TASKBAR_READD_COOLDOWN`] are ignored).
    last_taskbar_readd: Option<Instant>,
    /// Kind-only broadcast coalescer: one cooldown per broadcast class. Both
    /// resume power payloads (`PBT_APMRESUMEAUTOMATIC` / `PBT_APMRESUMESUSPEND`)
    /// are one class, and payloads/parameters are ignored, so a resumed system
    /// produces one refresh and a forged alternating-payload storm cannot bypass
    /// the cooldown (see [`crate::BroadcastCoalescer`]).
    broadcasts: BroadcastCoalescer,
}

thread_local! {
    static TRAY_STATE: RefCell<Option<TrayState>> = const { RefCell::new(None) };
    /// True only while this thread is tearing down its own tray host window:
    /// lets the real `WM_NCDESTROY` reach `DefWindowProcW` while a forged
    /// posted `WM_NCDESTROY` is ignored.
    static TRAY_HOST_TEARDOWN: Cell<bool> = const { Cell::new(false) };
}

/// Test seam: force the `TaskbarCreated` re-add to take the both-failed path
/// (a healthy shell makes `NIM_ADD`/`NIM_MODIFY` succeed, so the failure branch
/// would otherwise be untestable). Never compiled into non-test builds.
#[cfg(test)]
static FORCE_TASKBAR_READD_FAILURE: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Test seam: count `Shell_NotifyIconW(NIM_MODIFY)` calls made for tooltip
/// updates so the icon-id gate can be verified without inspecting the shell's
/// tooltip text. Never compiled into non-test builds.
#[cfg(test)]
static TOOLTIP_MODIFY_CALLS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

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
    let mut flags = NIF_MESSAGE | NIF_TIP;
    if !icon.0.is_null() {
        flags |= NIF_ICON;
    }
    let mut nid = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: icon_id,
        uFlags: flags,
        uCallbackMessage: TRAY_CALLBACK_MESSAGE,
        hIcon: icon,
        ..Default::default()
    };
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
    #[cfg(test)]
    TOOLTIP_MODIFY_CALLS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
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
        let mask_stride = s.div_ceil(32) * 4;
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
    TRAY_STATE.with(|cell| {
        if let Some(state) = cell.borrow().as_ref() {
            let _ = state.events.send(event);
        }
    });
    crate::signal_main_wake();
}

/// Apply the kind-only broadcast cooldown on the tray thread. `kind` selects
/// the cooldown slot; the message payload/wParam is deliberately not part of
/// the key, so different payloads of the same class (`PBT_APMRESUMEAUTOMATIC`
/// vs `PBT_APMRESUMESUSPEND`, or forged alternating values) coalesce to one
/// refresh event per cooldown.
fn broadcast_event_allowed(kind: BroadcastKind) -> bool {
    TRAY_STATE.with(|cell| {
        let mut guard = cell.borrow_mut();
        let Some(state) = guard.as_mut() else {
            return false;
        };
        state.broadcasts.allow(kind, Instant::now())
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
            // without holding the RefCell borrow. `wParam` must equal this
            // launch's random icon id (`set_tray_tooltip` posts it): a forged
            // or stale tooltip message is ignored instead of forcing a
            // synchronous `Shell_NotifyIconW(NIM_MODIFY)` call on the tray
            // thread.
            let payload = TRAY_STATE.with(|cell| {
                cell.borrow().as_ref().and_then(|state| {
                    (wparam.0 as u32 == state.icon_id).then(|| {
                        (
                            state.hwnd,
                            state.icon,
                            state.icon_id,
                            lock(&state.tooltips).clone(),
                        )
                    })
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
                && broadcast_event_allowed(BroadcastKind::Session)
            {
                send_tray_event(TrayEvent::SessionUnlocked);
            }
            return LRESULT(0);
        }
        // Display mode/resolution/DPI/monitor topology changed.
        WM_DISPLAYCHANGE => {
            if broadcast_event_allowed(BroadcastKind::Display) {
                send_tray_event(TrayEvent::DisplayChanged);
            }
            return LRESULT(0);
        }
        // Resume from sleep/hibernate: PBT_APMRESUMEAUTOMATIC (0x12) or
        // PBT_APMRESUMESUSPEND (0x7). Other power events (suspend etc.) are
        // left to the default handler and emit nothing.
        WM_POWERBROADCAST => {
            let event = wparam.0 as u32;
            if event == PBT_APMRESUMEAUTOMATIC || event == PBT_APMRESUMESUSPEND {
                // Both resume payloads are one class: the second half of a
                // genuine resume (or any forged alternating payload) inside the
                // cooldown is coalesced into the first event.
                if broadcast_event_allowed(BroadcastKind::Power) {
                    send_tray_event(TrayEvent::SystemResume);
                }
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
    // Re-add attempts are rate-limited: a repeated/forged `TaskbarCreated`
    // inside [`TASKBAR_READD_COOLDOWN`] is ignored before any shell call.
    let taskbar = TRAY_STATE.with(|cell| {
        let mut guard = cell.borrow_mut();
        let state = guard.as_mut()?;
        if state.taskbar_created_msg == 0 || msg != state.taskbar_created_msg {
            return None;
        }
        let now = Instant::now();
        if state
            .last_taskbar_readd
            .is_some_and(|at| now.saturating_duration_since(at) < TASKBAR_READD_COOLDOWN)
        {
            return None;
        }
        state.last_taskbar_readd = Some(now);
        let payload = (
            state.hwnd,
            state.icon,
            state.icon_id,
            lock(&state.tooltips).clone(),
        );
        Some(payload)
    });
    if let Some((state_hwnd, icon, icon_id, tip)) = taskbar {
        let nid = make_nid(state_hwnd, icon, &tip, icon_id);
        #[cfg(test)]
        let forced_failure = FORCE_TASKBAR_READD_FAILURE.load(std::sync::atomic::Ordering::SeqCst);
        #[cfg(not(test))]
        let forced_failure = false;
        let readd_failed = if forced_failure {
            true
        } else {
            // SAFETY: valid NOTIFYICONDATAW tied to this thread's window.
            unsafe {
                if !Shell_NotifyIconW(NIM_ADD, &nid).as_bool() {
                    // The shell may still have an entry for this icon (e.g. a
                    // TaskbarCreated broadcast for a taskbar DPI change); NIM_MODIFY
                    // keeps it. If both fail the icon is gone.
                    !Shell_NotifyIconW(NIM_MODIFY, &nid).as_bool()
                } else {
                    false
                }
            }
        };
        if readd_failed {
            // Both re-add attempts failed (or the shell is still restarting):
            // the host cannot restore its own icon, so ask the runtime to stop
            // this host and spawn a fresh one (the runtime logs it and applies
            // its normal retry cooldown if the respawn also fails).
            send_tray_event(TrayEvent::TrayLost);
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
                    // A right click supersedes any pending single left click:
                    // cancel the armed timer and clear the double-click
                    // suppression before emitting RightClick.
                    state.left_click_timer_armed = false;
                    state.ignore_next_lbuttonup = false;
                    // SAFETY: best-effort timer cancellation on our own window.
                    unsafe {
                        let _ = KillTimer(Some(state.hwnd), state.left_click_timer_id);
                    }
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

/// Signals the tray host's `done_event` when dropped: the outer tray-thread
/// closure holds it so done is signaled only *after* normal cleanup or the
/// outer panic cleanup (destroy_tray_state + TrayLost) has completed. This
/// keeps a bounded `stop_tray` wait from observing done before cleanup ends.
struct TrayDoneGuard(Arc<StopEvent>);

impl Drop for TrayDoneGuard {
    fn drop(&mut self) {
        self.0.signal();
    }
}

/// Poll-join a tray thread up to `timeout`; returns true when joined. On
/// timeout the handle is dropped (detached) instead of blocking shutdown.
fn join_bounded(join: thread::JoinHandle<()>, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while !join.is_finished() && Instant::now() < deadline {
        thread::sleep(TRAY_STOP_POLL);
    }
    if join.is_finished() {
        let _ = join.join();
        true
    } else {
        drop(join);
        false
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "tray thread entry receives all spawn-time handles, channels and stop events once"
)]
fn run_tray_thread(
    icon_rgba: Vec<u8>,
    size: u32,
    tooltips: Arc<Mutex<String>>,
    events: Sender<TrayEvent>,
    cookie: u64,
    icon_id: u32,
    class_name: String,
    ready_tx: mpsc::Sender<Result<(u32, isize), String>>,
    ready_ack: Arc<StopEvent>,
    ready_ack_ok: Arc<StopEvent>,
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
                last_taskbar_readd: None,
                broadcasts: BroadcastCoalescer::new(),
            });
        });

        #[cfg(test)]
        if class_name.contains("slowready") {
            // Simulate a slow synchronous Shell_NotifyIconW (busy taskbar) so
            // the readiness timeout can be exercised without a broken shell.
            thread::sleep(Duration::from_millis(2200));
        }

        if ready_tx.send(Ok((thread_id, hwnd.0 as isize))).is_err() {
            // Parent disappeared during startup (or the readiness handshake
            // timed out and dropped the receiver): clean up immediately.
            let state = TRAY_STATE.with(|cell| cell.borrow_mut().take());
            if let Some(state) = state {
                destroy_tray_state(state);
            }
            return;
        }
        crate::signal_main_wake();

        // The spawner signals `ready_ack` only when it hands the `TrayIcon` to
        // the runtime. If it timed out (or dropped the receiver) between our
        // successful `send` and its decision, no ack ever arrives: clean up
        // instead of pumping messages for a host nobody owns. Without this a
        // ready `send` that races the receiver drop leaves an orphan
        // window/icon and the runtime's 5 s retry installs a second icon.
        let ack_deadline = Instant::now() + TRAY_READY_ACK_TIMEOUT;
        while !ready_ack.is_signaled() {
            if Instant::now() >= ack_deadline {
                let state = TRAY_STATE.with(|cell| cell.borrow_mut().take());
                if let Some(state) = state {
                    let events = state.events.clone();
                    destroy_tray_state(state);
                    // Ask for a replacement if a runtime did keep the receiver
                    // (spawn returned Ok but was too slow to ack): it will
                    // stop/join this exiting host and respawn a fresh one.
                    let _ = events.send(TrayEvent::TrayLost);
                    crate::signal_main_wake();
                }
                return;
            }
            thread::sleep(Duration::from_millis(2));
        }
        // Confirm to the spawner that the ack was observed and the host is
        // entering its message loop (the spawner waits for this or for
        // done_event before returning Ok).
        ready_ack_ok.signal();

        #[cfg(test)]
        if class_name.contains("panictray") {
            // Simulate an unexpected panic outside the wndproc guard (the
            // wndproc itself catches panics) to exercise TrayLost-on-panic.
            panic!("forced tray host panic (test)");
        }

        let mut msg = MSG::default();
        loop {
            if stop_event.is_signaled() {
                break;
            }
            let ret = GetMessageW(&mut msg, None, 0, 0);
            if ret.0 == -1 {
                // The thread's message queue is unusable: this host can no
                // longer deliver tray events. Ask the runtime to replace it
                // (cleanup still runs below; the icon/window are removed).
                send_tray_event(TrayEvent::TrayLost);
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

        #[cfg(test)]
        if class_name.contains("slowstop") {
            // Simulate the tray thread being blocked in a synchronous
            // Shell_NotifyIcon call during teardown so the bounded `stop_tray`
            // wait can be exercised without a wedged shell.
            thread::sleep(Duration::from_millis(2500));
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
    let done_event = Arc::new(StopEvent::new()?);
    let thread_done = Arc::clone(&done_event);
    // Signaled by the `Ok` branch below once the `TrayIcon` is really handed to
    // the runtime; a ready-timeout detach never signals it, so the tray thread
    // cleans its window/icon up instead of becoming an orphan host (PS-11).
    let ready_ack = Arc::new(StopEvent::new()?);
    let thread_ack = Arc::clone(&ready_ack);
    let ack_ok = Arc::new(StopEvent::new()?);
    let thread_ack_ok = Arc::clone(&ack_ok);
    let (ready_tx, ready_rx) = mpsc::channel::<Result<(u32, isize), String>>();
    let (event_tx, event_rx) = mpsc::channel::<TrayEvent>();

    let join = thread::Builder::new()
        .name("smoothscroll-tray".to_owned())
        .spawn(move || {
            // Done is signaled only after the outer panic cleanup below (or
            // normal cleanup inside run_tray_thread) has completed.
            let _done_guard = TrayDoneGuard(thread_done);
            // The wndproc catches its own panics; a panic anywhere else in the
            // host thread (outside the wndproc guard) would otherwise leave the
            // runtime holding a `TrayIcon` whose thread/window/icon are gone.
            // Tear down any residue and ask the runtime to replace the host.
            let panicked = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                run_tray_thread(
                    icon_rgba,
                    size,
                    shared_thread,
                    event_tx,
                    cookie,
                    icon_id,
                    class_name,
                    ready_tx,
                    thread_ack,
                    thread_ack_ok,
                    thread_stop,
                );
            }))
            .is_err();
            if panicked {
                let state = TRAY_STATE.with(|cell| cell.borrow_mut().take());
                if let Some(state) = state {
                    let events = state.events.clone();
                    destroy_tray_state(state);
                    let _ = events.send(TrayEvent::TrayLost);
                    crate::signal_main_wake();
                }
            }
            // `_done_guard` drops here, after cleanup, signaling done_event.
        })
        .map_err(|e| format!("failed to spawn tray thread: {e}"))?;

    // Bounded readiness handshake: the tray thread runs synchronous shell calls
    // (`Shell_NotifyIconW(NIM_ADD)`, WTS registration) before reporting ready,
    // and those can take seconds when Explorer/the taskbar is busy. Never block
    // runtime startup or the main loop indefinitely on them.
    match ready_rx.recv_timeout(TRAY_READY_TIMEOUT) {
        Ok(Ok((thread_id, hwnd))) => {
            // Hand-off ack: only now is the host owned by the returned
            // `TrayIcon`; the tray thread was waiting for this signal before
            // entering its message loop. Wait for its confirmation (or its
            // done_event if it timed out and cleaned up) so we never return a
            // `TrayIcon` whose thread/window already died.
            ready_ack.signal();
            let confirm_deadline = Instant::now() + TRAY_ACK_CONFIRM_TIMEOUT;
            while !ack_ok.is_signaled()
                && !done_event.is_signaled()
                && Instant::now() < confirm_deadline
            {
                thread::sleep(Duration::from_millis(1));
            }
            if ack_ok.is_signaled() {
                // The thread confirmed the ack and entered its message loop,
                // so the handoff is complete (even if it dies immediately
                // afterwards, the runtime observes TrayLost through the event
                // channel). If it died before confirming, `ack_ok` is never
                // set and `done_event` wakes the wait below.
                Ok((
                    TrayIcon {
                        hwnd,
                        thread_id,
                        icon_id,
                        shared: shared_tooltip,
                        stop_event,
                        done_event,
                        join: Some(join),
                    },
                    event_rx,
                ))
            } else {
                // Host died during the handshake (done_event signalled) or did
                // not confirm in time: signal stop so a late-resumed thread
                // exits instead of becoming an orphan host, join it (bounded)
                // and report an error so the runtime can retry.
                stop_event.signal();
                let _ = join_bounded(join, TRAY_READY_ACK_TIMEOUT);
                Err("tray host exited before readiness was confirmed".to_owned())
            }
        }
        Ok(Err(e)) => {
            let _ = join_bounded(join, TRAY_READY_ACK_TIMEOUT);
            Err(e)
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            let _ = join_bounded(join, TRAY_READY_ACK_TIMEOUT);
            Err("tray thread exited before reporting readiness".to_owned())
        }
        Err(mpsc::RecvTimeoutError::Timeout) => {
            // Do NOT join: the tray thread may still be blocked inside a slow
            // synchronous shell call. Dropping `join` (and `ready_rx` here)
            // detaches it; when it eventually reaches its readiness send the
            // send fails and the existing receiver-gone path
            // (`run_tray_thread`) takes TRAY_STATE and destroys the icon/window,
            // then exits. A later retry spawns a fresh host (new random icon id,
            // so the detached host can never delete the new icon).
            drop(ready_rx);
            drop(join);
            Err(format!(
                "tray host did not report readiness within {} ms (slow/unresponsive shell); detached tray thread for cleanup",
                TRAY_READY_TIMEOUT.as_millis()
            ))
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
        // (the text travels through `icon.shared`). `wParam` carries the random
        // per-launch icon id so the tray host only honours tooltip requests
        // from this host's own `TrayIcon` (forged posts with another id are
        // ignored).
        let _ = unsafe {
            PostMessageW(
                Some(HWND(icon.hwnd as *mut c_void)),
                TRAY_TOOLTIP_MESSAGE,
                WPARAM(icon.icon_id as usize),
                LPARAM(0),
            )
        };
    }
}

/// Signal the tray thread's stop event, wake its message loop and join it; the
/// thread deletes the icon, destroys its window and frees the icon. Idempotent;
/// never relies on `WM_QUIT`.
///
/// The wait is bounded: the tray thread's wndproc/cleanup performs synchronous
/// `Shell_NotifyIconW` calls, which can block on a hung Explorer. If the thread
/// does not signal its done event within [`TRAY_STOP_TIMEOUT`] it is detached
/// (its random icon id and per-thread window state mean it can never delete a
/// newer tray host's icon; it removes its own window if the shell recovers).
pub(crate) fn stop_tray(icon: &mut TrayIcon) {
    if let Some(join) = icon.join.take() {
        icon.stop_event.signal();
        if icon.thread_id != 0 {
            // SAFETY: benign thread-queue wake-up so a blocked GetMessageW
            // returns; the loop's only stop condition is the stop event.
            // Failure means the thread already exited.
            let _ = unsafe { PostThreadMessageW(icon.thread_id, WM_NULL, WPARAM(0), LPARAM(0)) };
        }
        let deadline = Instant::now() + TRAY_STOP_TIMEOUT;
        while !icon.done_event.is_signaled() && Instant::now() < deadline {
            thread::sleep(TRAY_STOP_POLL);
        }
        if icon.done_event.is_signaled() {
            // done_event is signaled only after cleanup completes and the guard
            // drops as the thread's last action; bound the final join anyway.
            let _ = join_bounded(join, Duration::from_millis(250));
        }
        // Otherwise `join` is dropped here (detached): never hang shutdown on a
        // tray thread blocked in a synchronous shell call.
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
    use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, IsWindow, PBT_APMSUSPEND};

    #[test]
    fn random_click_timer_ids_are_nonzero_and_vary() {
        let ids: std::collections::HashSet<usize> =
            (0..64).map(|_| random_left_click_timer_id()).collect();
        assert!(ids.iter().all(|id| *id >= 1));
        assert!(ids.len() > 1, "per-launch timer ids must vary");
    }

    /// PS-3: the single-click timer must fire strictly after the system
    /// double-click window closes for every DCT Windows accepts (the old
    /// 2000 ms clamp fired at 2015 ms and split a slow double-click into
    /// `LeftClick` + `LeftDoubleClick`).
    #[test]
    fn left_click_delay_exceeds_windows_max_double_click_time() {
        // `MAX_LEFT_CLICK_DELAY_MS > MAX_SYSTEM_DOUBLE_CLICK_MS` is enforced at
        // compile time next to the constants.
        for dct in [
            0u32,
            1,
            100,
            199,
            200,
            350,
            500,
            900,
            1985,
            2000,
            2165,
            2500,
            3000,
            4999,
            MAX_SYSTEM_DOUBLE_CLICK_MS,
        ] {
            let delay = left_click_delay_for(dct);
            let effective_dct = if dct == 0 {
                DEFAULT_DOUBLE_CLICK_MS
            } else {
                dct
            };
            assert!(
                delay > effective_dct,
                "dct={dct}: delay {delay} ms must exceed the system double-click time {effective_dct} ms"
            );
            assert!(
                delay <= effective_dct.max(MIN_LEFT_CLICK_DELAY_MS) + LEFT_CLICK_MARGIN_MS,
                "dct={dct}: delay {delay} ms must not overshoot the margin"
            );
        }
        // Concrete values the probe mirrors (expected_click_delay_ms).
        assert_eq!(left_click_delay_for(0), 515, "0 falls back to 500+15");
        assert_eq!(
            left_click_delay_for(100),
            215,
            "fast DCT clamps up to 200+15"
        );
        assert_eq!(left_click_delay_for(500), 515);
        assert_eq!(left_click_delay_for(900), 915);
        assert_eq!(
            left_click_delay_for(2500),
            2515,
            "DCT>2000 is no longer clamped"
        );
        assert_eq!(left_click_delay_for(5000), 5015, "Windows DCT ceiling");
        assert_eq!(
            left_click_delay_for(5000 + 1000),
            6015,
            "bogus DCT above the ceiling is capped at 6000+15"
        );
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

    /// Post a message to the tray host window and return whether the post
    /// succeeded.
    fn post_to_tray(hwnd: isize, msg: u32, wparam: usize, lparam: isize) -> bool {
        // SAFETY: plain PostMessage to a test-owned tray host window.
        unsafe {
            PostMessageW(
                Some(HWND(hwnd as *mut c_void)),
                msg,
                WPARAM(wparam),
                LPARAM(lparam),
            )
        }
        .is_ok()
    }

    fn drain_events(rx: &Receiver<TrayEvent>) {
        while rx.try_recv().is_ok() {}
    }

    #[test]
    fn broadcast_refresh_events_coalesce_by_kind_and_ignore_payload() {
        let instance = format!("testbc{:x}{:x}", std::process::id(), random_icon_id());
        let cookie: u64 = 0x5343_0000_0000_0000 ^ ((std::process::id() as u64) << 8) ^ 0xB0B0;
        let (icon, rx) = spawn_tray_with_cookie_and_instance(
            vec![0u8; 32 * 32 * 4],
            32,
            "broadcast coalesce test",
            cookie,
            &instance,
        )
        .expect("tray host must start for the coalescing test");
        let hwnd = icon.hwnd;
        thread::sleep(Duration::from_millis(40));
        drain_events(&rx);

        // --- power resume: 0x12 + 0x7 (real resume pair) = one event ----------
        assert!(post_to_tray(
            hwnd,
            WM_POWERBROADCAST,
            PBT_APMRESUMEAUTOMATIC as usize,
            0
        ));
        assert!(
            matches!(
                rx.recv_timeout(Duration::from_secs(2)),
                Ok(TrayEvent::SystemResume)
            ),
            "first resume payload must emit SystemResume"
        );
        // The second half of the pair (and any forged alternating payload)
        // must coalesce inside the power cooldown instead of emitting again.
        for payload in [
            PBT_APMRESUMESUSPEND as usize,
            PBT_APMRESUMEAUTOMATIC as usize,
            PBT_APMRESUMESUSPEND as usize,
        ] {
            assert!(post_to_tray(hwnd, WM_POWERBROADCAST, payload, 0));
            assert!(
                rx.recv_timeout(Duration::from_millis(120)).is_err(),
                "alternating power payload must not bypass the kind cooldown"
            );
        }
        // Non-resume power events are ignored (and do not emit).
        assert!(post_to_tray(
            hwnd,
            WM_POWERBROADCAST,
            PBT_APMSUSPEND as usize,
            0
        ));
        assert!(
            rx.recv_timeout(Duration::from_millis(100)).is_err(),
            "non-resume power event must not emit"
        );

        // --- display: independent kind, burst coalesces ----------------------
        drain_events(&rx);
        for _ in 0..5 {
            assert!(post_to_tray(hwnd, WM_DISPLAYCHANGE, 0, 0));
        }
        assert!(
            matches!(
                rx.recv_timeout(Duration::from_secs(2)),
                Ok(TrayEvent::DisplayChanged)
            ),
            "display burst must emit one DisplayChanged"
        );
        assert!(
            rx.recv_timeout(Duration::from_millis(180)).is_err(),
            "display burst inside the cooldown must coalesce to one event"
        );

        // --- session unlock: independent kind, repeated unlock coalesces -----
        drain_events(&rx);
        assert!(post_to_tray(
            hwnd,
            WM_WTSSESSION_CHANGE,
            WTS_SESSION_UNLOCK as usize,
            0
        ));
        assert!(
            matches!(
                rx.recv_timeout(Duration::from_secs(2)),
                Ok(TrayEvent::SessionUnlocked)
            ),
            "unlock must emit SessionUnlocked"
        );
        assert!(post_to_tray(
            hwnd,
            WM_WTSSESSION_CHANGE,
            WTS_SESSION_UNLOCK as usize,
            0
        ));
        assert!(
            rx.recv_timeout(Duration::from_millis(150)).is_err(),
            "repeated unlock inside the cooldown must coalesce"
        );

        let t0 = Instant::now();
        icon.stop();
        assert!(
            t0.elapsed() < Duration::from_secs(2),
            "tray stop took {:?}",
            t0.elapsed()
        );
    }

    #[test]
    fn taskbar_created_readd_failure_emits_tray_lost() {
        struct ResetFailureFlag;
        impl Drop for ResetFailureFlag {
            fn drop(&mut self) {
                FORCE_TASKBAR_READD_FAILURE.store(false, std::sync::atomic::Ordering::SeqCst);
            }
        }

        let instance = format!("testtb{:x}{:x}", std::process::id(), random_icon_id());
        let cookie: u64 = 0x5343_0000_0000_0000 ^ ((std::process::id() as u64) << 8) ^ 0x7B7B;
        let (icon, rx) = spawn_tray_with_cookie_and_instance(
            vec![0u8; 32 * 32 * 4],
            32,
            "taskbar failure test",
            cookie,
            &instance,
        )
        .expect("tray host must start for the TaskbarCreated-failure test");
        let hwnd = icon.hwnd;
        thread::sleep(Duration::from_millis(40));
        drain_events(&rx);

        let tb_name = wide("TaskbarCreated");
        // SAFETY: plain RegisterWindowMessageW with a NUL-terminated name.
        let tb_msg = unsafe { RegisterWindowMessageW(PCWSTR(tb_name.as_ptr())) };
        assert_ne!(tb_msg, 0, "TaskbarCreated must be registrable");

        let _reset = ResetFailureFlag;
        FORCE_TASKBAR_READD_FAILURE.store(true, std::sync::atomic::Ordering::SeqCst);
        // Burst of forged/repeated TaskbarCreated posts: only the first inside
        // the cooldown may attempt the shell re-add (and, with the forced
        // failure, emit TrayLost); the rest are ignored before any shell call.
        for _ in 0..5 {
            assert!(post_to_tray(hwnd, tb_msg, 0, 0));
        }
        let lost = rx.recv_timeout(Duration::from_secs(2));
        assert!(
            matches!(lost, Ok(TrayEvent::TrayLost)),
            "failed TaskbarCreated re-add must emit TrayLost, got {lost:?}"
        );
        assert!(
            rx.recv_timeout(Duration::from_millis(200)).is_err(),
            "TaskbarCreated burst inside the 1 s cooldown must not trigger a second re-add/TrayLost"
        );
        // After the cooldown a later broadcast is accepted again.
        thread::sleep(Duration::from_millis(1050));
        assert!(post_to_tray(hwnd, tb_msg, 0, 0));
        let lost_again = rx.recv_timeout(Duration::from_secs(2));
        FORCE_TASKBAR_READD_FAILURE.store(false, std::sync::atomic::Ordering::SeqCst);
        assert!(
            matches!(lost_again, Ok(TrayEvent::TrayLost)),
            "TaskbarCreated after the cooldown must be processed again, got {lost_again:?}"
        );
        // The host stays alive until the runtime handles TrayLost (it stops and
        // respawns the host); the wndproc itself must not tear it down.
        assert!(
            unsafe { IsWindow(Some(HWND(hwnd as *mut c_void))) }.as_bool(),
            "failed re-add must leave teardown to the runtime"
        );

        let t0 = Instant::now();
        icon.stop();
        assert!(t0.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn tooltip_message_requires_icon_id_and_forged_posts_are_ignored() {
        let instance = format!("testtip{:x}{:x}", std::process::id(), random_icon_id());
        let cookie: u64 = 0x5343_0000_0000_0000 ^ ((std::process::id() as u64) << 8) ^ 0x71F0;
        let (icon, rx) = spawn_tray_with_cookie_and_instance(
            vec![0u8; 32 * 32 * 4],
            32,
            "tooltip auth test",
            cookie,
            &instance,
        )
        .expect("tray host must start for the tooltip-auth test");
        let hwnd = icon.hwnd;
        let icon_id = icon.icon_id();
        thread::sleep(Duration::from_millis(40));
        drain_events(&rx);
        TOOLTIP_MODIFY_CALLS.store(0, std::sync::atomic::Ordering::SeqCst);

        // Forged posts with a wrong/zero icon id must not reach the shell.
        for wrong in [0usize, icon_id.wrapping_add(1) as usize, 0xDEAD_BEEFusize] {
            assert!(post_to_tray(hwnd, TRAY_TOOLTIP_MESSAGE, wrong, 0));
        }
        thread::sleep(Duration::from_millis(150));
        assert_eq!(
            TOOLTIP_MODIFY_CALLS.load(std::sync::atomic::Ordering::SeqCst),
            0,
            "forged tooltip posts (wrong wParam) must not trigger Shell_NotifyIcon(NIM_MODIFY)"
        );

        // The legitimate path (`TrayIcon::set_tooltip`) posts wParam = icon id.
        icon.set_tooltip("tooltip auth test");
        let deadline = Instant::now() + Duration::from_secs(2);
        while TOOLTIP_MODIFY_CALLS.load(std::sync::atomic::Ordering::SeqCst) == 0
            && Instant::now() < deadline
        {
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            TOOLTIP_MODIFY_CALLS.load(std::sync::atomic::Ordering::SeqCst),
            1,
            "set_tooltip must reach the shell exactly once"
        );

        // A direct post carrying the correct icon id is accepted (same gate as
        // the internal path); a wrong id right after it is still ignored.
        assert!(post_to_tray(
            hwnd,
            TRAY_TOOLTIP_MESSAGE,
            icon_id as usize,
            0
        ));
        let deadline = Instant::now() + Duration::from_secs(2);
        while TOOLTIP_MODIFY_CALLS.load(std::sync::atomic::Ordering::SeqCst) < 2
            && Instant::now() < deadline
        {
            thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            TOOLTIP_MODIFY_CALLS.load(std::sync::atomic::Ordering::SeqCst),
            2,
            "correct-id tooltip post must be accepted"
        );
        assert!(post_to_tray(
            hwnd,
            TRAY_TOOLTIP_MESSAGE,
            icon_id.wrapping_add(1) as usize,
            0
        ));
        thread::sleep(Duration::from_millis(150));
        assert_eq!(
            TOOLTIP_MODIFY_CALLS.load(std::sync::atomic::Ordering::SeqCst),
            2,
            "wrong-id tooltip post after a valid one must still be ignored"
        );

        let t0 = Instant::now();
        icon.stop();
        assert!(t0.elapsed() < Duration::from_secs(2));
    }

    fn post_callback(hwnd: isize, icon_id: u32, mouse_msg: u32) -> bool {
        post_to_tray(
            hwnd,
            TRAY_CALLBACK_MESSAGE,
            icon_id as usize,
            mouse_msg as isize,
        )
    }

    /// A right click cancels an armed single-left-click timer and clears the
    /// double-click suppression flag before emitting RightClick.
    #[test]
    fn right_click_cancels_armed_left_click_and_resets_ignore_flag() {
        struct ResetDelay;
        impl Drop for ResetDelay {
            fn drop(&mut self) {
                FORCE_LEFT_CLICK_DELAY_MS.store(0, std::sync::atomic::Ordering::SeqCst);
            }
        }
        let _reset = ResetDelay;
        FORCE_LEFT_CLICK_DELAY_MS.store(200, std::sync::atomic::Ordering::SeqCst);

        let instance = format!("testrc{:x}{:x}", std::process::id(), random_icon_id());
        let cookie: u64 = 0x5343_0000_0000_0000 ^ ((std::process::id() as u64) << 8) ^ 0x7C7C;
        let (icon, rx) = spawn_tray_with_cookie_and_instance(
            vec![0u8; 32 * 32 * 4],
            32,
            "right click test",
            cookie,
            &instance,
        )
        .expect("tray host must start for right-click test");
        let hwnd = icon.hwnd;
        let icon_id = icon.icon_id();
        thread::sleep(Duration::from_millis(40));
        drain_events(&rx);

        // Arm the deferred single-click timer then immediately right-click.
        assert!(post_callback(hwnd, icon_id, WM_LBUTTONUP));
        assert!(post_callback(hwnd, icon_id, WM_RBUTTONUP));
        match rx.recv_timeout(Duration::from_secs(2)) {
            Ok(TrayEvent::RightClick { .. }) => {}
            other => panic!("right click must emit RightClick first, got {other:?}"),
        }
        // Wait past the (shortened) single-click delay: the armed timer must
        // have been cancelled so no LeftClick follows.
        assert!(
            rx.recv_timeout(Duration::from_millis(400)).is_err(),
            "right click must cancel the pending single-left-click timer"
        );

        // Double-click sets ignore_next_lbuttonup; RightClick clears it, so
        // the following LBUTTONUP arms the timer and emits LeftClick.
        assert!(post_callback(hwnd, icon_id, WM_LBUTTONDBLCLK));
        match rx.recv_timeout(Duration::from_secs(2)) {
            Ok(TrayEvent::LeftDoubleClick) => {}
            other => panic!("double click must emit LeftDoubleClick, got {other:?}"),
        }
        assert!(post_callback(hwnd, icon_id, WM_RBUTTONUP));
        match rx.recv_timeout(Duration::from_secs(2)) {
            Ok(TrayEvent::RightClick { .. }) => {}
            other => panic!("right click must emit RightClick, got {other:?}"),
        }
        assert!(post_callback(hwnd, icon_id, WM_LBUTTONUP));
        match rx.recv_timeout(Duration::from_secs(2)) {
            Ok(TrayEvent::LeftClick) => {}
            other => panic!(
                "RightClick must clear ignore_next_lbuttonup so LBUTTONUP emits LeftClick, got {other:?}"
            ),
        }

        icon.stop();
    }

    #[test]
    fn tray_thread_panic_after_ready_emits_tray_lost_and_cleans_up() {
        let instance = format!("panictray{:x}{:x}", std::process::id(), random_icon_id());
        let cookie: u64 = 0x5343_0000_0000_0000 ^ ((std::process::id() as u64) << 8) ^ 0x9A9A;
        let (icon, rx) = spawn_tray_with_cookie_and_instance(
            vec![0u8; 32 * 32 * 4],
            32,
            "panic liveness test",
            cookie,
            &instance,
        )
        .expect("tray host must report ready before the forced panic");
        let hwnd = icon.hwnd;
        let lost = rx.recv_timeout(Duration::from_secs(2));
        assert!(
            matches!(lost, Ok(TrayEvent::TrayLost)),
            "a tray thread panic outside the wndproc guard must emit TrayLost, got {lost:?}"
        );
        // The unwinding host's icon/window must have been cleaned up before the
        // event was emitted, and the runtime's bounded stop must not hang.
        let class_w = wide(&window_class(&instance));
        let cleanup_deadline = Instant::now() + Duration::from_secs(2);
        let mut gone = false;
        while Instant::now() < cleanup_deadline {
            // SAFETY: plain FindWindowW on the test's unique instance class.
            if unsafe { FindWindowW(PCWSTR(class_w.as_ptr()), PCWSTR::null()) }.is_err() {
                gone = true;
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert!(gone, "panicked tray host must destroy its window");
        let t0 = Instant::now();
        icon.stop();
        assert!(
            t0.elapsed() < Duration::from_secs(2),
            "stopping a dead tray host took {:?}",
            t0.elapsed()
        );
        // SAFETY: plain window query after cleanup.
        assert!(!unsafe { IsWindow(Some(HWND(hwnd as *mut c_void))) }.as_bool());
    }

    #[test]
    fn readiness_timeout_detaches_slow_tray_thread_and_it_self_cleans() {
        let instance = format!("slowready{:x}{:x}", std::process::id(), random_icon_id());
        let cookie: u64 = 0x5343_0000_0000_0000 ^ ((std::process::id() as u64) << 8) ^ 0x5EED;
        let t0 = Instant::now();
        let result = spawn_tray_with_cookie_and_instance(
            vec![0u8; 32 * 32 * 4],
            32,
            "slow ready test",
            cookie,
            &instance,
        );
        let elapsed = t0.elapsed();
        let err = match result {
            Err(err) => err,
            Ok(_) => panic!("slow tray host must time out instead of blocking"),
        };
        assert!(
            err.contains("did not report readiness"),
            "unexpected readiness error: {err}"
        );
        assert!(
            elapsed >= Duration::from_millis(1300) && elapsed < Duration::from_millis(2500),
            "readiness wait must be bounded near {TRAY_READY_TIMEOUT:?}, took {elapsed:?}"
        );

        // The detached thread finishes its simulated slow shell call (~2.2 s
        // after spawn), fails to send readiness, and must destroy its window.
        let class_w = wide(&window_class(&instance));
        let cleanup_deadline = Instant::now() + Duration::from_secs(3);
        let mut gone = false;
        while Instant::now() < cleanup_deadline {
            // SAFETY: plain FindWindowW on the test's unique instance class.
            if unsafe { FindWindowW(PCWSTR(class_w.as_ptr()), PCWSTR::null()) }.is_err() {
                gone = true;
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert!(
            gone,
            "detached slow tray host must clean up its window after the readiness send fails"
        );
    }

    #[test]
    fn stop_tray_is_bounded_when_thread_is_stuck_in_shell_call() {
        let instance = format!("slowstop{:x}{:x}", std::process::id(), random_icon_id());
        let cookie: u64 = 0x5343_0000_0000_0000 ^ ((std::process::id() as u64) << 8) ^ 0x5709;
        let (icon, _rx) = spawn_tray_with_cookie_and_instance(
            vec![0u8; 32 * 32 * 4],
            32,
            "slow stop test",
            cookie,
            &instance,
        )
        .expect("tray host must start for the bounded-stop test");
        let t0 = Instant::now();
        icon.stop();
        let elapsed = t0.elapsed();
        assert!(
            elapsed >= Duration::from_millis(1300) && elapsed < Duration::from_millis(2400),
            "stop must wait at most ~{TRAY_STOP_TIMEOUT:?} for a stuck tray thread, took {elapsed:?}"
        );
        // The detached thread is still sleeping in its simulated shell call;
        // once it finishes it must remove its own window without touching a
        // newer host. Wait for its cleanup (2.5 s from the loop exit).
        let class_w = wide(&window_class(&instance));
        let cleanup_deadline = Instant::now() + Duration::from_secs(3);
        let mut gone = false;
        while Instant::now() < cleanup_deadline {
            // SAFETY: plain FindWindowW on the test's unique instance class.
            if unsafe { FindWindowW(PCWSTR(class_w.as_ptr()), PCWSTR::null()) }.is_err() {
                gone = true;
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
        assert!(
            gone,
            "detached tray thread must clean up its own window once the shell call returns"
        );
    }
}
