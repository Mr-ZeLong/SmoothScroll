//! Global hotkey service on a dedicated thread.
//!
//! A hidden top-level window receives `WM_HOTKEY`; `HotkeyService::set` sends a
//! synchronous `SendMessageW` request to that window's thread, which swaps the
//! `RegisterHotKey` registration and returns the Win32 error text (e.g. "Hot
//! key is already registered.") through the request slot.

use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::mpsc::{self, Receiver, Sender};
use std::thread;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetMessageW, PostQuitMessage,
    PostThreadMessageW, SendMessageW, TranslateMessage, MSG, WINDOW_EX_STYLE, WM_APP, WM_DESTROY,
    WM_HOTKEY, WM_QUIT, WNDCLASSEXW, WS_OVERLAPPED,
};

use smoothscroll_core::settings::{parse_hotkey, ParsedHotkey};

use crate::util::{init_dpi_awareness, register_window_class, wide};
use crate::HotkeyService;

const HOTKEY_WINDOW_CLASS: &str = "SmoothScrollHotkeyHostNative";
const HOTKEY_ID: i32 = 0x5343;
/// Internal message: `lParam` points to a `HotkeySetRequest` owned by the caller.
const HOTKEY_SET_MESSAGE: u32 = WM_APP + 0x61;

struct HotkeyState {
    hwnd: HWND,
    events: Sender<()>,
    registered: bool,
    /// Accelerator currently registered (None when disabled).
    current: Option<String>,
}

thread_local! {
    static HOTKEY_STATE: RefCell<Option<HotkeyState>> = const { RefCell::new(None) };
}

/// Request payload passed by pointer through `SendMessageW` (the caller blocks
/// until the hotkey thread's window proc has written `result`, so the pointer
/// is valid for the whole call).
struct HotkeySetRequest {
    accelerator: String,
    result: Result<(), String>,
}

fn register_parsed(hwnd: HWND, parsed: &ParsedHotkey) -> windows::core::Result<()> {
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
    // SAFETY: `hwnd` is our own window on this thread; `parsed.vk` is a
    // virtual-key code (A-Z, 0-9, F1-F24, named keys) validated by parse_hotkey.
    unsafe { RegisterHotKey(Some(hwnd), HOTKEY_ID, mods, parsed.vk) }
}

fn unregister_on_thread(state: &mut HotkeyState) {
    // SAFETY: window-scoped hotkey id on the owning thread; unregistering an
    // absent id is harmless.
    unsafe {
        let _ = UnregisterHotKey(Some(state.hwnd), HOTKEY_ID);
    }
    state.registered = false;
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
    match register_parsed(state.hwnd, &parsed) {
        Ok(()) => {
            state.registered = true;
            state.current = Some(trimmed.to_owned());
            Ok(())
        }
        Err(e) => {
            // A failed change must not silently disable the user's existing
            // hotkey: try to restore the previous accelerator.
            let mut restored: Option<String> = None;
            if let Some(prev) = previous.as_deref() {
                if let Some(prev_parsed) = parse_hotkey(prev) {
                    if register_parsed(state.hwnd, &prev_parsed).is_ok() {
                        state.registered = true;
                        state.current = Some(prev.to_owned());
                        restored = Some(prev.to_owned());
                    }
                }
            }
            if restored.is_none() {
                state.registered = false;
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

unsafe extern "system" fn hotkey_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_HOTKEY => {
            let id = wparam.0 as i32;
            if id == HOTKEY_ID {
                HOTKEY_STATE.with(|cell| {
                    if let Some(state) = cell.borrow().as_ref() {
                        // If the receiver was dropped, keep the registration but
                        // drop the event silently.
                        let _ = state.events.send(());
                    }
                });
            }
            return LRESULT(0);
        }
        WM_DESTROY => {
            // SAFETY: standard WM_DESTROY handling; ends the message loop.
            unsafe { PostQuitMessage(0) };
            return LRESULT(0);
        }
        HOTKEY_SET_MESSAGE => {
            if lparam.0 == 0 {
                return LRESULT(0);
            }
            // SAFETY: the caller (`set_hotkey`) keeps the boxed request alive
            // until SendMessageW returns; this is the only accessor.
            let req = unsafe { &mut *(lparam.0 as *mut HotkeySetRequest) };
            let outcome = HOTKEY_STATE.with(|cell| {
                let mut guard = cell.borrow_mut();
                match guard.as_mut() {
                    Some(state) => register_on_thread(state, &req.accelerator),
                    None => Err("hotkey thread is not ready".to_owned()),
                }
            });
            req.result = outcome;
            return LRESULT(0);
        }
        _ => {}
    }
    // SAFETY: default handler for everything else.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn run_hotkey_thread(events: Sender<()>, ready_tx: mpsc::Sender<Result<(u32, isize), String>>) {
    init_dpi_awareness();
    // SAFETY: all resources are released on every exit path.
    unsafe {
        let hmod = match GetModuleHandleW(None) {
            Ok(h) => h,
            Err(e) => {
                let _ = ready_tx.send(Err(format!("GetModuleHandleW failed: {}", e.message())));
                return;
            }
        };
        let hinst = HINSTANCE::from(hmod);
        let class_w = wide(HOTKEY_WINDOW_CLASS);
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
                let _ = ready_tx.send(Err("CreateWindowExW returned NULL for hotkey host".to_owned()));
                return;
            }
            Err(e) => {
                let _ = ready_tx.send(Err(format!(
                    "CreateWindowExW(hotkey host) failed: {}",
                    e.message()
                )));
                return;
            }
        };

        let thread_id = GetCurrentThreadId();
        HOTKEY_STATE.with(|cell| {
            *cell.borrow_mut() = Some(HotkeyState {
                hwnd,
                events,
                registered: false,
                current: None,
            });
        });

        if ready_tx.send(Ok((thread_id, hwnd.0 as isize))).is_err() {
            let state = HOTKEY_STATE.with(|cell| cell.borrow_mut().take());
            if let Some(state) = state {
                let _ = UnregisterHotKey(Some(state.hwnd), HOTKEY_ID);
                let _ = DestroyWindow(state.hwnd);
            }
            return;
        }

        let mut msg = MSG::default();
        loop {
            let ret = GetMessageW(&mut msg, None, 0, 0);
            if ret.0 == 0 || ret.0 == -1 {
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let state = HOTKEY_STATE.with(|cell| cell.borrow_mut().take());
        if let Some(state) = state {
            let _ = UnregisterHotKey(Some(state.hwnd), HOTKEY_ID);
            let _ = DestroyWindow(state.hwnd);
        }
    }
}

/// Start the global hotkey thread. `spawn_hotkey` never fails; if the thread or
/// its hidden window could not be created, `HotkeyService::set` returns an
/// error and no hotkey is registered.
pub fn spawn_hotkey() -> (HotkeyService, Receiver<()>) {
    let (events_tx, events_rx) = mpsc::channel::<()>();
    let (ready_tx, ready_rx) = mpsc::channel::<Result<(u32, isize), String>>();
    let unavailable = || HotkeyService {
        hwnd: 0,
        thread_id: 0,
        join: None,
    };
    match thread::Builder::new()
        .name("smoothscroll-hotkey".to_owned())
        .spawn(move || {
            run_hotkey_thread(events_tx, ready_tx);
        }) {
        Ok(join) => match ready_rx.recv() {
            Ok(Ok((thread_id, hwnd))) => (
                HotkeyService {
                    hwnd,
                    thread_id,
                    join: Some(join),
                },
                events_rx,
            ),
            _ => {
                let _ = join.join();
                (unavailable(), events_rx)
            }
        },
        Err(_) => (unavailable(), events_rx),
    }
}

/// Register/replace the accelerator synchronously on the hotkey thread.
pub(crate) fn set_hotkey(service: &HotkeyService, accelerator: &str) -> Result<(), String> {
    if service.hwnd == 0 {
        return Err("hotkey service is not available (thread failed to start)".to_owned());
    }
    let mut request = Box::new(HotkeySetRequest {
        accelerator: accelerator.to_owned(),
        result: Err("hotkey request was not processed".to_owned()),
    });
    let ptr = (&mut *request as *mut HotkeySetRequest) as isize;
    // SAFETY: synchronous SendMessageW; `request` stays alive (boxed) until the
    // call returns, and the window proc only touches it during the call.
    unsafe {
        SendMessageW(
            HWND(service.hwnd as *mut c_void),
            HOTKEY_SET_MESSAGE,
            Some(WPARAM(0)),
            Some(LPARAM(ptr)),
        );
    }
    let HotkeySetRequest { result, .. } = *request;
    result
}

/// Post `WM_QUIT` to the hotkey thread and join it. The thread unregisters any
/// active hotkey before exiting. Idempotent.
pub(crate) fn stop_hotkey(service: &mut HotkeyService) {
    if let Some(join) = service.join.take() {
        if service.thread_id != 0 {
            // SAFETY: PostThreadMessageW to the hotkey thread; failure means it
            // already exited and join returns immediately.
            let _ = unsafe {
                PostThreadMessageW(service.thread_id, WM_QUIT, WPARAM(0), LPARAM(0))
            };
        }
        let _ = join.join();
        service.thread_id = 0;
        service.hwnd = 0;
    }
}

impl Drop for HotkeyService {
    fn drop(&mut self) {
        stop_hotkey(self);
    }
}
