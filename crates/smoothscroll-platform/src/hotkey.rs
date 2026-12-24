//! Global hotkey service on a dedicated thread.
//!
//! The accelerator is registered **thread-scoped** (`RegisterHotKey(None, …)`
//! with a per-launch random id), so `WM_HOTKEY` arrives as a thread-queue
//! message (`hwnd == NULL`) and is handled directly in this thread's message
//! loop. A hidden message-only window with a random per-launch class name
//! exists only as the synchronous control channel for `HotkeyService::set`
//! (`SendMessageW` with a per-request cookie; the request payload stays in a
//! mutex-protected slot). A window-targeted `WM_HOTKEY` is ignored, and the
//! host's stop event — not a queued `WM_QUIT` — is the only way to stop the
//! thread.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW,
    PostThreadMessageW, SendMessageTimeoutW, TranslateMessage, HWND_MESSAGE, MSG, SMTO_ABORTIFHUNG,
    WINDOW_EX_STYLE, WM_APP, WM_CLOSE, WM_DESTROY, WM_HOTKEY, WM_NCDESTROY, WM_NULL, WM_QUIT,
    WM_SYSCOMMAND, WNDCLASSEXW, WS_OVERLAPPED,
};

use smoothscroll_core::settings::{parse_hotkey, ParsedHotkey};

use crate::classify::random_icon_id;
use crate::util::{init_dpi_awareness, lock, register_window_class, wide, StopEvent};
use crate::HotkeyService;

/// Per-launch random hotkey id in the documented application range (0xBFFF
/// max). `WM_HOTKEY` (0x0312, below `WM_USER`) passes the UIPI filter, so a
/// fixed id would let a process toggle smoothing once it reached the thread
/// queue; the random id is never published and is only accepted in the
/// thread-queue `WM_HOTKEY` path (hwnd == NULL), never from a window message.
fn random_hotkey_id() -> i32 {
    ((random_icon_id() % 0xBFFE) as i32) + 1
}
/// Internal message: `wParam` carries a numeric request cookie; the request
/// payload lives in `HOTKEY_REQUEST` (never in a window-message pointer, so a
/// forged or stale message cannot make us dereference caller memory). It is a
/// `WM_APP`-range message (above `WM_USER`), so UIPI blocks it from lower
/// integrity processes; the cookie authenticates same-integrity/posted copies.
const HOTKEY_SET_MESSAGE: u32 = WM_APP + 0x61;
/// Timeout for the synchronous hotkey update round-trip.
const HOTKEY_SET_TIMEOUT_MS: u32 = 2000;

struct HotkeyState {
    /// Hidden message-only control window (random class, not enumerable).
    hwnd: HWND,
    events: Sender<()>,
    /// Per-launch random id used for `RegisterHotKey` and `WM_HOTKEY` matching.
    hotkey_id: i32,
    registered: bool,
    /// Virtual-key code of the currently registered accelerator; a
    /// thread-queue `WM_HOTKEY` must carry it in the high word of `lParam`.
    registered_vk: Option<u32>,
    /// Accelerator currently registered (None when disabled).
    current: Option<String>,
}

thread_local! {
    static HOTKEY_STATE: RefCell<Option<HotkeyState>> = const { RefCell::new(None) };
    /// True only while this thread is tearing down its own control window:
    /// lets the real `WM_NCDESTROY` reach `DefWindowProcW` while a forged
    /// posted `WM_NCDESTROY` is ignored.
    static HOTKEY_HOST_TEARDOWN: Cell<bool> = const { Cell::new(false) };
}

/// In-flight `HotkeyService::set` request. `set_hotkey` stores it, sends only
/// the cookie in `wParam`, and reads the result back after the message returns.
struct PendingHotkeySet {
    cookie: u64,
    accelerator: String,
    result: Option<Result<(), String>>,
}

static HOTKEY_REQUEST: Mutex<Option<PendingHotkeySet>> = Mutex::new(None);
static NEXT_HOTKEY_COOKIE: AtomicU64 = AtomicU64::new(0x5343_0000_0000_0001);

/// Register `parsed` on the calling (hotkey) thread with `hotkey_id`.
/// `RegisterHotKey(None, …)` binds the hotkey to the thread: `WM_HOTKEY` is
/// posted to the thread queue (`hwnd == NULL`) and cannot be forged by a
/// posted window message.
fn register_parsed(hotkey_id: i32, parsed: &ParsedHotkey) -> windows::core::Result<()> {
    let mut mods = MOD_NOREPEAT;
    if parsed.ctrl {
        mods = mods | MOD_CONTROL;
    }
    if parsed.alt {
        mods = mods | MOD_ALT;
    }
    if parsed.shift {
        mods = mods | MOD_SHIFT;
    }
    if parsed.win {
        mods = mods | MOD_WIN;
    }
    // SAFETY: called on the hotkey thread (thread-scoped registration); `vk` is
    // a virtual-key code (A-Z, 0-9, F1-F24, named keys) validated by parse_hotkey.
    unsafe { RegisterHotKey(None, hotkey_id, mods, parsed.vk) }
}

fn unregister_on_thread(state: &mut HotkeyState) {
    // SAFETY: thread-scoped hotkey id on the owning (hotkey) thread;
    // unregistering an absent id is harmless.
    unsafe {
        let _ = UnregisterHotKey(None, state.hotkey_id);
    }
    state.registered = false;
    state.registered_vk = None;
    state.current = None;
}

fn register_on_thread(state: &mut HotkeyState, accelerator: &str) -> Result<(), String> {
    let trimmed = accelerator.trim();
    // Empty/whitespace means "disable the global hotkey" (a valid setting).
    if trimmed.is_empty() {
        unregister_on_thread(state);
        return Ok(());
    }
    // Parse before touching the current registration: an invalid accelerator
    // leaves an already-registered hotkey untouched.
    let Some(parsed) = parse_hotkey(trimmed) else {
        return Err(format!(
            "invalid hotkey accelerator '{accelerator}' (expected e.g. Ctrl+Alt+S; use an empty value to disable)"
        ));
    };

    let previous = state.current.clone();
    unregister_on_thread(state);
    match register_parsed(state.hotkey_id, &parsed) {
        Ok(()) => {
            state.registered = true;
            state.registered_vk = Some(parsed.vk);
            state.current = Some(trimmed.to_owned());
            Ok(())
        }
        Err(e) => {
            // A failed change must not silently disable the user's existing
            // hotkey: try to restore the previous accelerator.
            let mut restored: Option<String> = None;
            if let Some(prev) = previous.as_deref() {
                if let Some(prev_parsed) = parse_hotkey(prev) {
                    if register_parsed(state.hotkey_id, &prev_parsed).is_ok() {
                        state.registered = true;
                        state.registered_vk = Some(prev_parsed.vk);
                        state.current = Some(prev.to_owned());
                        restored = Some(prev.to_owned());
                    }
                }
            }
            if restored.is_none() {
                state.registered = false;
                state.registered_vk = None;
                state.current = None;
            }
            let suffix = match restored {
                Some(prev) => format!("; kept previous hotkey '{prev}'"),
                None => String::new(),
            };
            Err(format!(
                "failed to register hotkey '{trimmed}': {} (0x{:08X}){suffix}",
                e.message(),
                e.code().0 as u32
            ))
        }
    }
}

/// `catch_unwind` wrapper: a panic inside the hotkey window proc must never
/// unwind across the FFI boundary (it would abort the process).
unsafe extern "system" fn hotkey_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        hotkey_wndproc_inner(hwnd, msg, wparam, lparam)
    })) {
        Ok(result) => result,
        // SAFETY: default handling for a message whose handler panicked.
        Err(_) => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
    }
}

fn hotkey_wndproc_inner(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_HOTKEY => {
            // Hotkeys are registered thread-scoped (`RegisterHotKey(None, …)`),
            // so a legitimate WM_HOTKEY arrives on the thread queue with
            // hwnd == NULL and is handled in `run_hotkey_thread`. A
            // window-targeted WM_HOTKEY (e.g. `PostMessage(hwnd, WM_HOTKEY,
            // id, …)` from another process) is never accepted.
            return LRESULT(0);
        }
        WM_CLOSE | WM_DESTROY | WM_QUIT | WM_SYSCOMMAND => {
            // Posted lifecycle/command messages are below WM_USER and pass
            // UIPI; they must never end the hotkey thread or alter the hidden
            // control window. Stop is driven only by the host's stop event.
            return LRESULT(0);
        }
        WM_NCDESTROY => {
            if !HOTKEY_HOST_TEARDOWN.with(|flag| flag.get()) {
                return LRESULT(0);
            }
        }
        HOTKEY_SET_MESSAGE => {
            let cookie = wparam.0 as u64;
            let accelerator = {
                let slot = lock(&HOTKEY_REQUEST);
                match slot.as_ref() {
                    Some(pending) if pending.cookie == cookie => Some(pending.accelerator.clone()),
                    // Unknown/stale cookie (forged message or timed-out request):
                    // ignore without touching any pointer or state.
                    _ => None,
                }
            };
            let Some(accelerator) = accelerator else {
                return LRESULT(0);
            };
            let outcome = HOTKEY_STATE.with(|cell| {
                let mut guard = cell.borrow_mut();
                match guard.as_mut() {
                    Some(state) => register_on_thread(state, &accelerator),
                    None => Err("hotkey thread is not ready".to_owned()),
                }
            });
            let mut slot = lock(&HOTKEY_REQUEST);
            if let Some(pending) = slot.as_mut() {
                if pending.cookie == cookie {
                    pending.result = Some(outcome);
                }
            }
            return LRESULT(0);
        }
        _ => {}
    }
    // SAFETY: default handler for everything else.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

/// Destroy the hidden control window on the hotkey thread; marks teardown so
/// the resulting `WM_NCDESTROY` gets normal default handling.
fn destroy_hotkey_window(hwnd: HWND) {
    HOTKEY_HOST_TEARDOWN.with(|flag| flag.set(true));
    // SAFETY: our own control window created on this thread.
    let _ = unsafe { DestroyWindow(hwnd) };
    HOTKEY_HOST_TEARDOWN.with(|flag| flag.set(false));
}

fn run_hotkey_thread(
    events: Sender<()>,
    ready_tx: mpsc::Sender<Result<(u32, isize), String>>,
    stop_event: Arc<StopEvent>,
    hotkey_id: i32,
) {
    init_dpi_awareness();
    // SAFETY: all resources are released on every exit path.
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
        // Per-launch random class name: the control window is message-only and
        // not discoverable by `FindWindow`/`EnumWindows`; this is the only
        // window that receives the cookie-gated `HOTKEY_SET_MESSAGE`.
        let class_name = format!(
            "SmoothScrollHotkeyHost_{:08x}{:08x}",
            random_icon_id(),
            random_icon_id()
        );
        let class_w = wide(&class_name);
        let title_w = wide("SmoothScroll hotkey host");
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(hotkey_wndproc),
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
            // Message-only window (`HWND_MESSAGE`): receives posted/sent
            // messages (the set control channel) but is not enumerated.
            Some(HWND_MESSAGE),
            None,
            Some(hinst),
            None,
        ) {
            Ok(h) if !h.0.is_null() => h,
            Ok(_) => {
                let _ = ready_tx.send(Err(
                    "CreateWindowExW returned NULL for hotkey host".to_owned()
                ));
                crate::signal_main_wake();
                return;
            }
            Err(e) => {
                let _ = ready_tx.send(Err(format!(
                    "CreateWindowExW(hotkey host) failed: {}",
                    e.message()
                )));
                crate::signal_main_wake();
                return;
            }
        };

        let thread_id = GetCurrentThreadId();
        HOTKEY_STATE.with(|cell| {
            *cell.borrow_mut() = Some(HotkeyState {
                hwnd,
                events,
                hotkey_id,
                registered: false,
                registered_vk: None,
                current: None,
            });
        });

        if ready_tx.send(Ok((thread_id, hwnd.0 as isize))).is_err() {
            let state = HOTKEY_STATE.with(|cell| cell.borrow_mut().take());
            if let Some(state) = state {
                let _ = UnregisterHotKey(None, state.hotkey_id);
                destroy_hotkey_window(state.hwnd);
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
            if msg.hwnd.0.is_null() {
                // Thread-queued messages: the legitimate `WM_HOTKEY` from the
                // thread-scoped `RegisterHotKey(None, …)` registration, or the
                // benign stop wake-up. Anything else (e.g. a forged thread
                // WM_CLOSE/WM_DESTROY/WM_QUIT) is ignored.
                if msg.message == WM_HOTKEY {
                    let id = msg.wParam.0 as i32;
                    // Low word = modifiers, high word = virtual-key code.
                    let vk = ((msg.lParam.0 >> 16) & 0xFFFF) as u32;
                    let accepted = HOTKEY_STATE.with(|cell| {
                        let guard = cell.borrow();
                        match guard.as_ref() {
                            Some(state)
                                if state.registered
                                    && state.hotkey_id == id
                                    && state.registered_vk == Some(vk) =>
                            {
                                // If the receiver was dropped, keep the
                                // registration but drop the event silently.
                                let _ = state.events.send(());
                                true
                            }
                            _ => false,
                        }
                    });
                    if accepted {
                        crate::signal_main_wake();
                    }
                }
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let state = HOTKEY_STATE.with(|cell| cell.borrow_mut().take());
        if let Some(state) = state {
            // Thread-scoped unregistration must run on the hotkey thread.
            let _ = UnregisterHotKey(None, state.hotkey_id);
            destroy_hotkey_window(state.hwnd);
        }
    }
}

/// Service value for a hotkey thread that could not start ("never fails"
/// contract): `set` returns an error and no hotkey is registered.
fn unavailable_hotkey() -> HotkeyService {
    HotkeyService {
        hwnd: 0,
        thread_id: 0,
        hotkey_id: 0,
        stop_event: Arc::new(StopEvent::unavailable()),
        join: None,
    }
}

/// Start the global hotkey thread. `spawn_hotkey` never fails; if the thread or
/// its hidden control window could not be created, `HotkeyService::set`
/// returns an error and no hotkey is registered.
pub fn spawn_hotkey() -> (HotkeyService, Receiver<()>) {
    let (events_tx, events_rx) = mpsc::channel::<()>();
    let (ready_tx, ready_rx) = mpsc::channel::<Result<(u32, isize), String>>();
    let stop_event = match StopEvent::new() {
        Ok(event) => Arc::new(event),
        Err(_) => return (unavailable_hotkey(), events_rx),
    };
    let thread_stop = Arc::clone(&stop_event);
    let hotkey_id = random_hotkey_id();
    match thread::Builder::new()
        .name("smoothscroll-hotkey".to_owned())
        .spawn(move || {
            run_hotkey_thread(events_tx, ready_tx, thread_stop, hotkey_id);
        }) {
        Ok(join) => match ready_rx.recv() {
            Ok(Ok((thread_id, hwnd))) => (
                HotkeyService {
                    hwnd,
                    thread_id,
                    hotkey_id,
                    stop_event,
                    join: Some(join),
                },
                events_rx,
            ),
            _ => {
                let _ = join.join();
                (unavailable_hotkey(), events_rx)
            }
        },
        Err(_) => (unavailable_hotkey(), events_rx),
    }
}

/// Register/replace the accelerator synchronously on the hotkey thread.
pub(crate) fn set_hotkey(service: &HotkeyService, accelerator: &str) -> Result<(), String> {
    if service.hwnd == 0 {
        return Err("hotkey service is not available (thread failed to start)".to_owned());
    }
    let cookie = NEXT_HOTKEY_COOKIE.fetch_add(1, Ordering::Relaxed);
    {
        let mut slot = lock(&HOTKEY_REQUEST);
        if slot.is_some() {
            return Err("another hotkey update is already in progress".to_owned());
        }
        *slot = Some(PendingHotkeySet {
            cookie,
            accelerator: accelerator.to_owned(),
            result: None,
        });
    }
    // SAFETY: synchronous window message carrying only a numeric cookie; the
    // request payload lives in `HOTKEY_REQUEST`, never behind an lParam pointer.
    // The timeout keeps a wedged hotkey thread from blocking the caller forever.
    let _ = unsafe {
        SendMessageTimeoutW(
            HWND(service.hwnd as *mut c_void),
            HOTKEY_SET_MESSAGE,
            WPARAM(cookie as usize),
            LPARAM(0),
            SMTO_ABORTIFHUNG,
            HOTKEY_SET_TIMEOUT_MS,
            None,
        )
    };
    let mut slot = lock(&HOTKEY_REQUEST);
    let result = slot.take().and_then(|pending| {
        (pending.cookie == cookie)
            .then_some(pending.result)
            .flatten()
    });
    result.unwrap_or_else(|| Err("hotkey request timed out or was not processed".to_owned()))
}

/// Signal the hotkey thread's stop event, wake its message loop and join it.
/// The thread unregisters any active hotkey and destroys its hidden control
/// window before exiting. Idempotent; never relies on `WM_QUIT`.
pub(crate) fn stop_hotkey(service: &mut HotkeyService) {
    if let Some(join) = service.join.take() {
        service.stop_event.signal();
        if service.thread_id != 0 {
            // SAFETY: benign thread-queue wake-up so a blocked GetMessageW
            // returns; the loop's only stop condition is the stop event.
            // Failure means the thread already exited.
            let _ = unsafe { PostThreadMessageW(service.thread_id, WM_NULL, WPARAM(0), LPARAM(0)) };
        }
        let _ = join.join();
        service.thread_id = 0;
        service.hwnd = 0;
        service.hotkey_id = 0;
    }
}

impl Drop for HotkeyService {
    fn drop(&mut self) {
        stop_hotkey(self);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};
    use windows::Win32::UI::WindowsAndMessaging::{IsWindow, PostMessageW};

    #[test]
    fn random_hotkey_ids_are_in_range_and_vary() {
        let ids: std::collections::HashSet<i32> = (0..64).map(|_| random_hotkey_id()).collect();
        assert!(ids.iter().all(|id| (1..=0xBFFF).contains(id)));
        assert!(ids.len() > 1, "per-launch ids must vary");
    }

    #[test]
    fn forged_lifecycle_messages_and_window_hotkey_do_not_break_hotkey_host() {
        let (service, rx) = spawn_hotkey();
        assert_ne!(service.hwnd, 0, "hotkey host must start");
        assert_ne!(service.thread_id, 0, "hotkey thread id must be reported");
        assert_ne!(service.hotkey_id, 0, "hotkey id must be allocated");
        let hwnd = HWND(service.hwnd as *mut c_void);
        let thread_id = service.thread_id;
        let hotkey_id = service.hotkey_id;

        // Pick an accelerator unlikely to be taken on the test machine.
        let candidates = [
            "Ctrl+Alt+Shift+F12",
            "Ctrl+Alt+Shift+F11",
            "Ctrl+Alt+Shift+F10",
            "Ctrl+Alt+Shift+F9",
            "Ctrl+Alt+Shift+F8",
            "Ctrl+Alt+Shift+F7",
        ];
        let mut errors = Vec::new();
        let mut accel = None;
        let mut vk = 0u32;
        for candidate in candidates {
            match service.set(candidate) {
                Ok(()) => {
                    accel = Some(candidate);
                    vk = parse_hotkey(candidate).expect("test accelerator parses").vk;
                    break;
                }
                Err(e) => errors.push(format!("{candidate}: {e}")),
            }
        }
        let accel = accel.unwrap_or_else(|| {
            panic!(
                "no candidate accelerator could be registered: {}",
                errors.join("; ")
            )
        });

        // Invalid accelerator is rejected without dropping the live
        // registration; a second service still gets the "already in use" error
        // for the same accelerator under thread-scoped registration.
        assert!(
            service.set("NotAKey").is_err(),
            "invalid accelerator must be rejected"
        );
        let (other, _other_rx) = spawn_hotkey();
        assert!(
            other.set(accel).is_err(),
            "a second hotkey service must not be able to take the same accelerator"
        );
        other.stop();

        // SAFETY: plain window/thread queries with handles created by this test.
        assert!(unsafe { IsWindow(Some(hwnd)) }.as_bool());
        let vk_lparam = LPARAM(((vk as usize) << 16) as isize);

        // The old attack: a window-targeted `WM_HOTKEY` with the correct id/vk
        // must be ignored (hotkeys are registered thread-scoped).
        // SAFETY: plain PostMessageW to our own hidden control window.
        let _ =
            unsafe { PostMessageW(Some(hwnd), WM_HOTKEY, WPARAM(hotkey_id as usize), vk_lparam) };
        assert!(
            rx.recv_timeout(Duration::from_millis(150)).is_err(),
            "window-targeted WM_HOTKEY must be ignored"
        );

        // Forged thread/window lifecycle messages (all below WM_USER and hence
        // not blocked by UIPI) must not stop or destroy the hotkey host.
        // SAFETY: plain PostMessage/PostThreadMessage calls with valid handles.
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
        // SAFETY: plain window/thread queries after forged messages.
        assert!(
            unsafe { IsWindow(Some(hwnd)) }.as_bool(),
            "forged WM_CLOSE/WM_DESTROY/WM_NCDESTROY must not destroy the hotkey control window"
        );
        assert!(
            unsafe { PostThreadMessageW(thread_id, WM_NULL, WPARAM(0), LPARAM(0)) }.is_ok(),
            "hotkey thread must still be alive and pumping messages"
        );

        // A thread-queue WM_HOTKEY with the wrong id or wrong virtual-key code
        // is ignored (the random id/vk must match the live registration).
        let wrong_id = if hotkey_id == 1 { 2 } else { hotkey_id - 1 };
        // SAFETY: plain PostThreadMessageW to our hotkey thread.
        let _ = unsafe {
            PostThreadMessageW(thread_id, WM_HOTKEY, WPARAM(wrong_id as usize), vk_lparam)
        };
        assert!(
            rx.recv_timeout(Duration::from_millis(150)).is_err(),
            "thread WM_HOTKEY with a wrong id must be ignored"
        );
        let wrong_vk = if vk == 0x7B { 0x7A } else { 0x7B };
        // SAFETY: plain PostThreadMessageW to our hotkey thread.
        let _ = unsafe {
            PostThreadMessageW(
                thread_id,
                WM_HOTKEY,
                WPARAM(hotkey_id as usize),
                LPARAM(((wrong_vk as usize) << 16) as isize),
            )
        };
        assert!(
            rx.recv_timeout(Duration::from_millis(150)).is_err(),
            "thread WM_HOTKEY with a wrong virtual-key code must be ignored"
        );

        // The legitimate delivery path (`RegisterHotKey(None, …)` posts
        // WM_HOTKEY to the thread queue) still fires after all forged traffic.
        // SAFETY: plain PostThreadMessageW to our hotkey thread.
        unsafe {
            let _ = PostThreadMessageW(thread_id, WM_HOTKEY, WPARAM(hotkey_id as usize), vk_lparam);
        }
        rx.recv_timeout(Duration::from_secs(2))
            .unwrap_or_else(|e| panic!("thread-queue WM_HOTKEY for {accel} must fire: {e}"));

        // Normal stop still works: unregisters, destroys the control window and
        // joins promptly.
        let t0 = Instant::now();
        service.stop();
        assert!(
            t0.elapsed() < Duration::from_secs(2),
            "hotkey stop took {:?}",
            t0.elapsed()
        );
        // SAFETY: plain window/thread queries after stop.
        assert!(
            !unsafe { IsWindow(Some(hwnd)) }.as_bool(),
            "stop must destroy the hotkey control window"
        );
        assert!(
            unsafe { PostThreadMessageW(thread_id, WM_NULL, WPARAM(0), LPARAM(0)) }.is_err(),
            "hotkey thread must have exited after stop"
        );

        // The accelerator was unregistered on the hotkey thread: a fresh
        // service can take it immediately.
        let (service2, _rx2) = spawn_hotkey();
        service2
            .set(accel)
            .expect("accelerator must be free after stop unregistered it");
        service2.stop();
    }
}
