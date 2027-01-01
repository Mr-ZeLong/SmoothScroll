//! Low-level mouse hook (`WH_MOUSE_LL`) thread + wheel event emission.
//!
//! The hook is installed on a dedicated thread that owns a hidden top-level
//! window and pumps messages. The hidden window is also the Raw Input sink
//! (`RIDEV_INPUTSINK`) used to track the last device (key + touchpad flag).
//!
//! The hook callback resolves the target window/process (cached, lazily) and
//! modifiers/device for physical events; our own `WHEEL_MARKER` frames skip
//! that work and carry only the cheap fields. Foreign injected non-marker
//! events keep the cheap device/modifier fields but skip target resolution:
//! the runtime discards them unless `--allow-injected` is enabled, in which
//! case it resolves the target under the cursor itself from `target == None`.
//! It then asks the user closure whether to swallow the event, and returns `1`
//! to swallow or `CallNextHookEx` to pass it through. If the closure panics,
//! the event is passed through (never let a panic cross the FFI boundary).

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WAIT_OBJECT_0, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::{GetCurrentThreadId, INFINITE};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT,
    KEYEVENTF_KEYUP, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_HWHEEL, MOUSEEVENTF_MOVE,
    MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEINPUT, VIRTUAL_KEY, VK_CONTROL, VK_LWIN,
    VK_MENU, VK_RWIN, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos,
    GetSystemMetrics, MsgWaitForMultipleObjectsEx, PeekMessageW, PostMessageW, SetWindowsHookExW,
    TranslateMessage, UnhookWindowsHookEx, HHOOK, LLMHF_INJECTED, LLMHF_LOWER_IL_INJECTED, MSG,
    MSLLHOOKSTRUCT, MWMO_INPUTAVAILABLE, PM_REMOVE, QS_ALLINPUT, SM_CXVIRTUALSCREEN,
    SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, WH_MOUSE_LL, WINDOW_EX_STYLE,
    WM_CLOSE, WM_DESTROY, WM_INPUT, WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCDESTROY,
    WM_QUIT, WM_SYSCOMMAND, WNDCLASSEXW, WS_OVERLAPPED,
};

use crate::util::{guard_ffi, init_dpi_awareness, register_window_class, wide, StopEvent};
use crate::{MouseHook, RawWheelEvent, WHEEL_MARKER};
use smoothscroll_core::routing::{Axis, Modifiers};

/// Only one low-level mouse hook per process is supported; this guards the
/// thread-local callback slot from being clobbered by a second spawn.
static HOOK_ACTIVE: AtomicBool = AtomicBool::new(false);

/// Process-wide count of low-level mouse hook callbacks. Incremented for every
/// invocation (all mouse events — wheel or not, injected or physical, our
/// `WHEEL_MARKER` frames or probe moves, or foreign) *before* any
/// filtering/fast-path work, so the runtime can detect a hook the OS silently
/// removed (physical Raw Input activity that never reaches this counter, or
/// cursor movement with an unchanged counter) and reinstall it. Wraps only
/// after 2^64 events; reset only by process restart (it is not per-hook and is
/// not cleared on reinstall).
static HOOK_EVENT_COUNT: AtomicU64 = AtomicU64::new(0);

/// Process-wide count of wheel events the hook callback **swallowed** (returned
/// `LRESULT(1)` / `true`). Monotonic, wraps only after 2^64 events and is not
/// reset on reinstall. The probe uses this to verify that the swallow return
/// path is really taken for a swallowed marker event (returning `true` in the
/// callback is the product's core "replace the OS wheel with smooth output"
/// behaviour; only observing that the callback ran would not catch a hook that
/// stopped swallowing).
static HOOK_SWALLOWED_COUNT: AtomicU64 = AtomicU64::new(0);

/// Callback-latency telemetry (threshold 50 ms): number of hook callbacks whose
/// target resolution + user callback took at least [`SLOW_CALLBACK_MS`], and
/// the all-time maximum observed duration in milliseconds. Process-wide,
/// monotonic, no logging from the hook thread (callers poll these).
const SLOW_CALLBACK_MS: u32 = 50;
static HOOK_SLOW_CALLBACK_COUNT: AtomicU64 = AtomicU64::new(0);
static HOOK_MAX_CALLBACK_MS: AtomicU32 = AtomicU32::new(0);

/// How long `probe_mouse_hook_alive` waits for its marker move to show up in
/// [`HOOK_EVENT_COUNT`].
const PROBE_ROUNDTRIP_TIMEOUT_MS: u64 = 250;
/// Maximum time `spawn_mouse_hook` waits for the hook thread to report
/// readiness. The pre-ready work is local Win32 setup; this only prevents a
/// wedged window creation/hook install from blocking runtime startup forever.
const HOOK_READY_TIMEOUT: Duration = Duration::from_millis(1500);
/// Upper bound for `stop_mouse_hook` before detaching the hook thread.
const HOOK_STOP_TIMEOUT: Duration = Duration::from_millis(2000);
/// Poll interval while `stop_mouse_hook` waits for the done event / finished
/// join handle.
const HOOK_STOP_POLL: Duration = Duration::from_millis(2);

/// Test-only seam: makes the next non-marker wheel event panic during target
/// resolution so the `catch_unwind` guard around the hook callback body (F-05)
/// can be exercised deterministically.
#[cfg(test)]
static TEST_PANIC_IN_TARGET_RESOLUTION: AtomicBool = AtomicBool::new(false);

/// Test-only seam: panics once on the hook thread immediately after readiness
/// has been reported, so the RAII teardown guard (F-05/F-06 style) can be
/// exercised deterministically: unhook, Raw Input unregister, host-window
/// destroy and callback clear must all still run and `HOOK_ACTIVE` must clear.
#[cfg(test)]
static TEST_PANIC_AFTER_READY: AtomicBool = AtomicBool::new(false);

/// Test-only seam: make `register_input` appear to fail on the next hook
/// spawn so the `raw_input_registered() == false` fallback can be tested.
#[cfg(test)]
static TEST_FAIL_RAW_INPUT_REGISTER: AtomicBool = AtomicBool::new(false);

/// Test-only seam: delay the hook thread's readiness report so the bounded
/// `spawn_mouse_hook` handshake can be exercised without a wedged Win32 call.
#[cfg(test)]
static TEST_FORCE_SLOW_HOOK_READY_MS: AtomicU64 = AtomicU64::new(0);

/// Releases the single-active guard and signals the hook's done event when the
/// hook thread exits (normal return or panic unwind), after all teardown has
/// run. Done is signalled after `HOOK_ACTIVE` is cleared so a reinstall never
/// observes a half-torn-down hook and `stop()` observers see the released guard.
struct ActiveGuard(Arc<StopEvent>);
impl Drop for ActiveGuard {
    fn drop(&mut self) {
        HOOK_ACTIVE.store(false, Ordering::SeqCst);
        self.0.signal();
    }
}

type HookCallback = Option<Box<dyn Fn(RawWheelEvent) -> bool>>;

thread_local! {
    /// User callback for the hook thread. `try_borrow` in the hook proc keeps a
    /// re-entrant event (e.g. callback pumps messages) from panicking.
    static HOOK_CALLBACK: RefCell<HookCallback> = const { RefCell::new(None) };
}

// ---------------------------------------------------------------------------
// Hook thread
// ---------------------------------------------------------------------------

thread_local! {
    /// True only while this thread is tearing down its own hook host window:
    /// lets the real `WM_NCDESTROY` reach `DefWindowProcW` while a forged
    /// posted `WM_NCDESTROY` is ignored.
    static HOOK_HOST_TEARDOWN: Cell<bool> = const { Cell::new(false) };
}

/// Destroy the hook host window on the hook thread; marks teardown so the
/// resulting `WM_NCDESTROY` gets normal default handling.
fn destroy_hook_window(hwnd: HWND) {
    HOOK_HOST_TEARDOWN.with(|flag| flag.set(true));
    // SAFETY: our own host window created on this thread.
    let _ = unsafe { DestroyWindow(hwnd) };
    HOOK_HOST_TEARDOWN.with(|flag| flag.set(false));
}

/// Owns the installed `WH_MOUSE_LL` hook and its host window and performs the
/// complete teardown on every exit path of the hook thread, including a panic
/// unwind: unhook first (no further callbacks can run), then remove Raw Input,
/// destroy the host window and clear the thread-local user callback.
///
/// Created immediately after `SetWindowsHookExW` succeeds and dropped on the
/// hook thread before `ActiveGuard` releases `HOOK_ACTIVE`, so a reinstall can
/// never observe a half-torn-down hook.
struct HookTeardown {
    hhook: HHOOK,
    hwnd: HWND,
    raw_input_registered: Arc<AtomicBool>,
}

impl Drop for HookTeardown {
    fn drop(&mut self) {
        // SAFETY: `hhook`/`hwnd` were created on this thread and are owned here;
        // `Drop` runs on the hook thread (normal return or unwind).
        unsafe {
            let _ = UnhookWindowsHookEx(self.hhook);
        }
        crate::input::unregister_input();
        self.raw_input_registered.store(false, Ordering::SeqCst);
        destroy_hook_window(self.hwnd);
        // `try_borrow_mut` keeps Drop panic-free even if a callback were still
        // borrowed while unwinding; `take` clears it for the next hook thread.
        HOOK_CALLBACK.with(|cell| {
            if let Ok(mut slot) = cell.try_borrow_mut() {
                slot.take();
            }
        });
    }
}

/// Window proc for the hook thread's hidden window: handles `WM_INPUT`
/// (Raw Input sink) and rejects externally posted lifecycle/command messages
/// (`WM_CLOSE`, `WM_DESTROY`, `WM_QUIT`, `WM_SYSCOMMAND`, and a forged
/// `WM_NCDESTROY`); everything else goes to `DefWindowProcW`.
unsafe extern "system" fn hook_host_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_CLOSE | WM_DESTROY | WM_QUIT | WM_SYSCOMMAND => {
            // All below WM_USER (pass UIPI); a posted copy from another process
            // must never close/destroy the Raw Input sink or alter its state.
            // The hook thread stops only when its own stop event is signalled.
            return LRESULT(0);
        }
        WM_NCDESTROY => {
            if !HOOK_HOST_TEARDOWN.with(|flag| flag.get()) {
                return LRESULT(0);
            }
        }
        WM_INPUT => {
            // A panic in raw-input classification must not unwind across the
            // FFI boundary; drop the report and keep the message pump alive.
            guard_ffi((), || crate::input::note_raw_input(lparam));
        }
        _ => {}
    }
    // SAFETY: DefWindowProcW is the documented default handler (and is required
    // for WM_INPUT cleanup).
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn key_down(vk: i32) -> bool {
    // SAFETY: GetAsyncKeyState takes a virtual-key code and has no preconditions.
    unsafe { (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 }
}

/// Read the modifiers routing and quick-scroll care about, including the
/// Windows key (`VK_LWIN`/`VK_RWIN`). `Modifiers.win` makes Win chords pass
/// through routing untouched (`Ctrl+Win+wheel` etc.) and lets the hotkey
/// recorder / accelerator parser treat `Win+...` consistently.
fn read_modifiers() -> Modifiers {
    Modifiers {
        ctrl: key_down(VK_CONTROL.0 as i32),
        alt: key_down(VK_MENU.0 as i32),
        shift: key_down(VK_SHIFT.0 as i32),
        win: key_down(VK_LWIN.0 as i32) || key_down(VK_RWIN.0 as i32),
    }
}

/// Record one measured callback duration (milliseconds, already truncated).
fn record_callback_latency(elapsed: Duration) {
    let ms = elapsed.as_millis().min(u32::MAX as u128) as u32;
    HOOK_MAX_CALLBACK_MS.fetch_max(ms, Ordering::Relaxed);
    if ms >= SLOW_CALLBACK_MS {
        HOOK_SLOW_CALLBACK_COUNT.fetch_add(1, Ordering::Relaxed);
    }
}

/// Low-level mouse hook callback. Runs on the hook thread.
///
/// The cheap `code`/`lparam` checks run outside the guard (they cannot panic);
/// everything else — target/device/modifier resolution, timekeeping and the
/// user callback — runs under `catch_unwind`. A panic anywhere in that work
/// must never unwind across this `extern "system"` boundary: the event is
/// passed through unchanged.
unsafe extern "system" fn mouse_hook_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // Count every invocation before any filtering: this is the liveness signal
    // used by the runtime's hook-health check (see `hook_event_count`).
    HOOK_EVENT_COUNT.fetch_add(1, Ordering::Relaxed);
    // SAFETY: `CallNextHookEx` may be called with any code/params; it forwards
    // to the next hook in the chain.
    let pass_through = || unsafe { CallNextHookEx(None, code, wparam, lparam) };
    if code < 0 || lparam.0 == 0 {
        return pass_through();
    }
    // `Some(swallow)` = the user callback decided; `None` = pass through (also
    // the fallback if resolution/callback panicked).
    match guard_ffi(None, || unsafe { mouse_hook_proc_checked(wparam, lparam) }) {
        // Returning non-zero swallows the event.
        Some(true) => {
            HOOK_SWALLOWED_COUNT.fetch_add(1, Ordering::Relaxed);
            LRESULT(1)
        }
        Some(false) | None => pass_through(),
    }
}

/// Body of [`mouse_hook_proc`] for a valid `code >= 0`/non-null `lparam`:
/// returns `Some(swallow)` for a wheel event the callback decided on, or
/// `None` to pass the event through unchanged.
///
/// # Safety
/// `lparam` must point to a valid `MSLLHOOKSTRUCT` (guaranteed for `WH_MOUSE_LL`
/// with `code >= 0` while the callback runs).
unsafe fn mouse_hook_proc_checked(wparam: WPARAM, lparam: LPARAM) -> Option<bool> {
    let msg = (wparam.0 & 0xFFFF) as u32;
    if msg == WM_MOUSEMOVE {
        // SAFETY: for WH_MOUSE_LL with code >= 0, lparam points to a valid
        // MSLLHOOKSTRUCT valid for the duration of the callback.
        let info = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
        let injected = (info.flags & (LLMHF_INJECTED | LLMHF_LOWER_IL_INJECTED)) != 0;
        if injected && info.dwExtraInfo == WHEEL_MARKER {
            // Same-position marker move from `probe_mouse_hook_alive`: swallow
            // it so no window receives even a zero-displacement WM_MOUSEMOVE.
            // The event was already counted in HOOK_EVENT_COUNT above, so the
            // diagnostic probe and hook-health checks still see the roundtrip.
            return Some(true);
        }
        return None;
    }
    if msg != WM_MOUSEWHEEL && msg != WM_MOUSEHWHEEL {
        return None;
    }
    // SAFETY: for WH_MOUSE_LL with code >= 0, lparam points to a valid
    // MSLLHOOKSTRUCT valid for the duration of the callback.
    let info = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };

    let axis = if msg == WM_MOUSEWHEEL {
        Axis::Vertical
    } else {
        Axis::Horizontal
    };
    // Wheel delta is the high-order word of mouseData, signed.
    let delta = ((info.mouseData >> 16) as u16 as i16) as i32;
    let injected = (info.flags & (LLMHF_INJECTED | LLMHF_LOWER_IL_INJECTED)) != 0;
    let x = info.pt.x;
    let y = info.pt.y;
    let time_ms = crate::monotonic_ms();
    // Callback-latency telemetry: measured around target/device/modifier
    // resolution and the user callback (the only non-trivial work here). Early
    // non-wheel returns above are not measured.
    let started = Instant::now();

    // Our own injected frames (`WHEEL_MARKER`) are reported to the callback with
    // only the cheap fields; the runtime uses `extra_info` to pass them through
    // and never reads target/device/modifiers for them. Resolving those for
    // every emitted frame at 160-240 Hz would be pure hook-thread overhead.
    // Physical events get full routing metadata (lazily resolved target).
    // Foreign injected non-marker events are discarded by the runtime unless
    // `--allow-injected` is on; that mode resolves the cursor target itself
    // when `target` is `None` (runtime/hook.rs), so only the cheap device and
    // modifier fields are collected here and the expensive target/process
    // lookup is skipped. This keeps `--allow-injected` routing (modifiers,
    // touchpad/device classification, delta) intact.
    let own_marker = info.dwExtraInfo == WHEEL_MARKER;
    let (target, device_key, touchpad_device, modifiers) = if own_marker {
        (None, None, false, Modifiers::default())
    } else if injected {
        let (device_key, touchpad_device) = crate::input::last_device();
        (None, device_key, touchpad_device, read_modifiers())
    } else {
        #[cfg(test)]
        if TEST_PANIC_IN_TARGET_RESOLUTION.swap(false, Ordering::SeqCst) {
            panic!("forced hook target-resolution panic (test)");
        }
        // Resolve the window/app under the event's screen coordinates. The
        // target cache in `apps` keeps repeat events cheap (an `Arc` clone with
        // no string allocation on a hit); the hook path is lazy (see
        // `apps::app_under_point_arc`).
        let target = crate::apps::app_under_point_arc(x, y);
        let (device_key, touchpad_device) = crate::input::last_device();
        (target, device_key, touchpad_device, read_modifiers())
    };

    let event = RawWheelEvent {
        axis,
        delta,
        x,
        y,
        time_ms,
        modifiers,
        injected,
        extra_info: info.dwExtraInfo,
        target,
        device_key,
        touchpad_device,
    };

    let swallow = HOOK_CALLBACK.with(|cell| match cell.try_borrow() {
        Ok(borrow) => match borrow.as_ref() {
            Some(cb) => {
                // A panic in the user closure must not unwind across the FFI
                // boundary; treat it as "pass the physical event through".
                std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| cb(event)))
                    .unwrap_or(false)
            }
            None => false,
        },
        // Re-entrant event while the callback is running: pass through.
        Err(_) => false,
    });
    record_callback_latency(started.elapsed());

    Some(swallow)
}

/// Process-wide total of low-level mouse hook callback invocations.
///
/// Monotonic (wrapping `u64`) for the lifetime of the process; increments for
/// every mouse event the hook sees, including non-wheel events (movement,
/// buttons) and our own `WHEEL_MARKER` injected frames. A runtime health check
/// can treat "cursor/input activity observed but count unchanged" as a silently
/// removed hook and reinstall it (drop the old `MouseHook`, spawn a new one).
pub(crate) fn hook_event_count() -> u64 {
    HOOK_EVENT_COUNT.load(Ordering::Relaxed)
}

/// Count of wheel events the hook callback swallowed (returned `LRESULT(1)`).
///
/// Process-wide, monotonic (not reset on reinstall). Incremented only when the
/// user callback returns `Some(true)`; panics and pass-through never count.
pub(crate) fn hook_swallowed_count() -> u64 {
    HOOK_SWALLOWED_COUNT.load(Ordering::Relaxed)
}

/// Count of hook callbacks whose resolution + user callback took >= 50 ms.
///
/// Process-wide and monotonic (never reset on hook reinstall). A rising count
/// means the hook thread is at risk of the OS `LowLevelHooksTimeout` (which
/// silently removes the hook): inspect the app callback / target resolution.
pub(crate) fn hook_slow_callback_count() -> u64 {
    HOOK_SLOW_CALLBACK_COUNT.load(Ordering::Relaxed)
}

/// All-time maximum observed hook callback duration (target resolution + user
/// callback), in whole milliseconds. Process-wide, monotonic.
pub(crate) fn hook_max_callback_ms() -> u32 {
    HOOK_MAX_CALLBACK_MS.load(Ordering::Relaxed)
}

fn wait_event_count_change(baseline: u64, deadline: Instant) -> bool {
    // Short exponential backoff instead of a fixed 2 ms poll: the marker event
    // is normally observed within a millisecond or two, while a blocked
    // injection backs off to 8 ms slices without ever exceeding the deadline.
    let mut delay = Duration::from_millis(1);
    loop {
        if hook_event_count() != baseline {
            return true;
        }
        let now = Instant::now();
        if now >= deadline {
            return false;
        }
        let remaining = deadline - now;
        thread::sleep(delay.min(remaining));
        delay = (delay * 2).min(Duration::from_millis(8));
    }
}

/// Map a physical desktop pixel to the `SendInput` normalized absolute
/// coordinate for the virtual desktop (`MOUSEEVENTF_VIRTUALDESK`).
///
/// Ceiling division (never below the exact position) makes the OS's inverse
/// mapping land back on the same pixel whether it truncates or rounds; the
/// trade-off is at most one 1/65535 step of upward bias, i.e. a small fraction
/// of a pixel. Clamped to `0..=65535`; a 1-pixel or degenerate span maps to 0.
fn absolute_virtual_desktop_coords(
    x: i32,
    y: i32,
    left: i32,
    top: i32,
    width: i32,
    height: i32,
) -> (i32, i32) {
    fn axis(value: i32, origin: i32, span: i32) -> i32 {
        if span <= 1 || value <= origin {
            return 0;
        }
        if value >= origin + span - 1 {
            return 65535;
        }
        let offset = i64::from(value - origin);
        let denom = i64::from(span - 1);
        ((offset * 65535 + denom - 1) / denom) as i32
    }
    (axis(x, left, width), axis(y, top, height))
}

/// Inject a **same-position** marker mouse move: an absolute move to the
/// current cursor position carrying [`WHEEL_MARKER`].
///
/// `SendInput` moves to the same pixel, so the cursor does not move and Windows
/// does not deliver a `WM_MOUSEMOVE` to the window under the cursor; the
/// low-level hook still receives and counts the event, then swallows it on the
/// marker fast path (see `mouse_hook_proc`). A zero-delta relative move or
/// zero-delta wheel is dropped before `WH_MOUSE_LL` on current Windows builds,
/// which is why this uses an absolute same-position move.
///
/// Returns true when `SendInput` inserted exactly one event.
fn emit_probe_move() -> bool {
    let mut pt = POINT::default();
    // SAFETY: plain Win32 queries with valid out-pointers / metric indices.
    let (left, top, width, height) = unsafe {
        if GetCursorPos(&mut pt).is_err() {
            return false;
        }
        (
            GetSystemMetrics(SM_XVIRTUALSCREEN),
            GetSystemMetrics(SM_YVIRTUALSCREEN),
            GetSystemMetrics(SM_CXVIRTUALSCREEN),
            GetSystemMetrics(SM_CYVIRTUALSCREEN),
        )
    };
    let (nx, ny) = absolute_virtual_desktop_coords(pt.x, pt.y, left, top, width, height);
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: nx,
                dy: ny,
                mouseData: 0,
                dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                time: 0,
                dwExtraInfo: WHEEL_MARKER,
            },
        },
    };
    // SAFETY: one fully initialised INPUT (CBUFFER size passed explicitly);
    // SendInput only reads the slice.
    let sent = unsafe { SendInput(&[input], size_of::<INPUT>() as i32) };
    sent == 1
}

/// Diagnostic round-trip liveness probe for the low-level mouse hook: injects
/// one same-position marker mouse move ([`emit_probe_move`]) and reports
/// whether [`hook_event_count`] advances within
/// [`PROBE_ROUNDTRIP_TIMEOUT_MS`].
///
/// The runtime never calls this periodically (synthetic input resets the
/// Windows idle timer, and older wheel-based versions were visible to apps).
/// Normal liveness uses physical Raw Input activity vs [`hook_event_count`]
/// (`raw_mouse_activity_count`) while idle; the runtime calls this one-shot
/// only to confirm a *suspected* removal (two-tick Raw-only mismatch) before
/// paying for a hook reinstall, so a swallowing foreign hook or a UIPI/touchpad
/// event stream cannot cause reinstall churn.
///
/// Returns `false` when the hook is gone/removed or when `SendInput` itself was
/// blocked (e.g. an elevated foreground window / UIPI).
pub fn probe_mouse_hook_alive() -> bool {
    let before = hook_event_count();
    if !emit_probe_move() {
        return false;
    }
    wait_event_count_change(
        before,
        Instant::now() + Duration::from_millis(PROBE_ROUNDTRIP_TIMEOUT_MS),
    )
}

fn run_hook_thread<F>(
    on_event: F,
    ready_tx: mpsc::Sender<Result<(u32, isize), String>>,
    stop_event: Arc<StopEvent>,
    raw_input_registered: Arc<AtomicBool>,
) where
    F: Fn(RawWheelEvent) -> bool + Send + 'static,
{
    init_dpi_awareness();

    // SAFETY: everything below is Win32 setup/teardown; every early return
    // cleans up what was created up to that point.
    unsafe {
        let hmod = match GetModuleHandleW(None) {
            Ok(h) => h,
            Err(e) => {
                let _ = ready_tx.send(Err(format!("GetModuleHandleW failed: {}", e.message())));
                return;
            }
        };
        let hinst = HINSTANCE::from(hmod);

        let class_w = wide(crate::HOOK_WINDOW_CLASS);
        let title_w = wide("SmoothScroll hook host");
        let wc = WNDCLASSEXW {
            cbSize: size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(hook_host_wndproc),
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
                let _ =
                    ready_tx.send(Err("CreateWindowExW returned NULL for hook host".to_owned()));
                return;
            }
            Err(e) => {
                let _ = ready_tx.send(Err(format!(
                    "CreateWindowExW(hook host) failed: {}",
                    e.message()
                )));
                return;
            }
        };

        // Raw Input is best-effort device tracking; the hook itself is still
        // useful without it (device_key/touchpad_device then stay None/false).
        // The result is propagated via the shared `raw_input_registered` flag
        // (exposed as `MouseHook::raw_input_registered`) so the runtime can
        // fall back to probe-based liveness when registration failed.
        #[cfg(test)]
        let register_result = if TEST_FAIL_RAW_INPUT_REGISTER.swap(false, Ordering::SeqCst) {
            Err("forced Raw Input registration failure (test)".to_owned())
        } else {
            crate::input::register_input(hwnd)
        };
        #[cfg(not(test))]
        let register_result = crate::input::register_input(hwnd);
        let raw_input_ok = register_result.is_ok();
        raw_input_registered.store(raw_input_ok, Ordering::SeqCst);

        let hhook = match SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook_proc), Some(hinst), 0) {
            Ok(h) if !h.0.is_null() => h,
            Ok(_) => {
                crate::input::unregister_input();
                raw_input_registered.store(false, Ordering::SeqCst);
                destroy_hook_window(hwnd);
                let _ = ready_tx.send(Err(
                    "SetWindowsHookExW(WH_MOUSE_LL) returned NULL".to_owned()
                ));
                return;
            }
            Err(e) => {
                crate::input::unregister_input();
                raw_input_registered.store(false, Ordering::SeqCst);
                destroy_hook_window(hwnd);
                let _ = ready_tx.send(Err(format!(
                    "SetWindowsHookExW(WH_MOUSE_LL) failed: {}",
                    e.message()
                )));
                return;
            }
        };
        // Own the installed hook + host window from here on: every return or
        // panic unwind on this thread runs the full teardown in `Drop`
        // (unhook, Raw Input unregister, host-window destroy, callback clear).
        let _teardown = HookTeardown {
            hhook,
            hwnd,
            raw_input_registered: Arc::clone(&raw_input_registered),
        };

        // Install the callback before announcing readiness (the hook is already
        // live, so a callback could arrive immediately).
        HOOK_CALLBACK.with(|cell| {
            *cell.borrow_mut() = Some(Box::new(on_event));
        });

        let thread_id = GetCurrentThreadId();
        #[cfg(test)]
        {
            let slow_ms = TEST_FORCE_SLOW_HOOK_READY_MS.load(Ordering::SeqCst);
            if slow_ms > 0 {
                // Simulate a slow pre-ready phase so the spawn ready timeout can
                // be exercised without a wedged Win32 call.
                thread::sleep(Duration::from_millis(slow_ms));
            }
        }
        if ready_tx.send(Ok((thread_id, hwnd.0 as isize))).is_err() {
            // Parent vanished while starting up: `_teardown` cleans up on return.
            return;
        }
        #[cfg(test)]
        if TEST_PANIC_AFTER_READY.swap(false, Ordering::SeqCst) {
            panic!("forced hook-thread panic after hook install (test)");
        }

        // Message pump: required for WH_MOUSE_LL callbacks and for WM_INPUT.
        // The stop event is part of the wait set (`MsgWaitForMultipleObjectsEx`),
        // so `stop_mouse_hook` wakes this loop by signaling the event alone; a
        // failed/absent `PostThreadMessageW` can never leave the thread blocked.
        // Queued messages are drained with `PeekMessageW`; thread-queued messages
        // (forged `PostThreadMessage`, thread `WM_QUIT`, ...) have no window and
        // are discarded, never dispatched. The stop event is the only condition
        // that ends the loop, so a forged `WM_QUIT` can never terminate it.
        let stop_handle = stop_event.handle();
        let mut msg = MSG::default();
        loop {
            if stop_event.is_signaled() {
                break;
            }
            // SAFETY (outer block): `stop_handle` is the live stop event owned
            // by `stop_event`; QS_ALLINPUT wakes for window/thread input
            // messages and MWMO_INPUTAVAILABLE reports already-queued input.
            let wait = MsgWaitForMultipleObjectsEx(
                Some(&[stop_handle]),
                INFINITE,
                QS_ALLINPUT,
                MWMO_INPUTAVAILABLE,
            );
            if wait == WAIT_OBJECT_0 {
                // Stop event signaled.
                break;
            }
            if wait.0 != WAIT_OBJECT_0.0 + 1 {
                // WAIT_FAILED (or an unexpected result): stop pumping;
                // `_teardown` unhooks/destroys so the runtime can reinstall.
                break;
            }
            // Input is available: drain without blocking, checking the stop
            // event between messages so a busy input stream cannot delay stop.
            loop {
                if stop_event.is_signaled() {
                    break;
                }
                // SAFETY (outer block): valid MSG out-pointer; PM_REMOVE drains
                // one message for this thread (any window or thread-queued).
                let has = PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool();
                if !has {
                    break;
                }
                // Thread-queued messages (forged PostThreadMessage, forged
                // thread WM_QUIT) have no window; never dispatch them.
                if msg.hwnd.0.is_null() {
                    continue;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        // `_teardown` performs the unhook/unregister/destroy/callback-clear on
        // normal exit or unwind when this scope ends.
    }
}

/// Install a `WH_MOUSE_LL` hook on a dedicated thread with its own message loop.
///
/// Returns once the hook is installed (or with the Win32 error text if
/// installation failed). The callback runs on the hook thread.
pub fn spawn_mouse_hook<F>(on_event: F) -> Result<MouseHook, String>
where
    F: Fn(RawWheelEvent) -> bool + Send + 'static,
{
    if HOOK_ACTIVE
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Err("a low-level mouse hook is already active in this process".to_owned());
    }
    let stop_event = match StopEvent::new() {
        Ok(event) => Arc::new(event),
        Err(e) => {
            HOOK_ACTIVE.store(false, Ordering::SeqCst);
            return Err(format!("mouse hook stop event unavailable: {e}"));
        }
    };
    let done_event = match StopEvent::new() {
        Ok(event) => Arc::new(event),
        Err(e) => {
            HOOK_ACTIVE.store(false, Ordering::SeqCst);
            return Err(format!("mouse hook done event unavailable: {e}"));
        }
    };
    let raw_input_registered = Arc::new(AtomicBool::new(false));
    let thread_stop = Arc::clone(&stop_event);
    let thread_done = Arc::clone(&done_event);
    let thread_raw_input = Arc::clone(&raw_input_registered);
    let (ready_tx, ready_rx) = mpsc::channel::<Result<(u32, isize), String>>();
    let join = match thread::Builder::new()
        .name("smoothscroll-mouse-hook".to_owned())
        .spawn(move || {
            // ActiveGuard releases HOOK_ACTIVE *then* signals done_event after
            // run_hook_thread's teardown returns (normal exit or panic unwind).
            let _guard = ActiveGuard(thread_done);
            run_hook_thread(on_event, ready_tx, thread_stop, thread_raw_input);
        }) {
        Ok(j) => j,
        Err(e) => {
            HOOK_ACTIVE.store(false, Ordering::SeqCst);
            return Err(format!("failed to spawn mouse hook thread: {e}"));
        }
    };

    match ready_rx.recv_timeout(HOOK_READY_TIMEOUT) {
        Ok(Ok((thread_id, hwnd))) => Ok(MouseHook {
            thread_id,
            hwnd,
            stop_event,
            done_event,
            raw_input_registered,
            join: Some(join),
        }),
        Ok(Err(e)) => {
            let _ = join.join();
            HOOK_ACTIVE.store(false, Ordering::SeqCst);
            Err(e)
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            let _ = join.join();
            HOOK_ACTIVE.store(false, Ordering::SeqCst);
            Err("mouse hook thread exited before reporting readiness".to_owned())
        }
        Err(mpsc::RecvTimeoutError::Timeout) => {
            // Signal stop and detach: never join a thread that may be wedged in
            // window/hook creation. The stop event makes the message loop exit
            // immediately once it is reached, a late ready send fails (receiver
            // dropped) and teardown runs, and the ActiveGuard releases
            // HOOK_ACTIVE + signals done_event. We deliberately do not clear
            // HOOK_ACTIVE here: the detached thread still owns the guard until
            // it finishes tearing down.
            stop_event.signal();
            drop(ready_rx);
            drop(join);
            Err(format!(
                "mouse hook did not report readiness within {} ms; detached hook thread for cleanup",
                HOOK_READY_TIMEOUT.as_millis()
            ))
        }
    }
}

/// Signal the hook thread's stop event and join it. Idempotent (subsequent
/// calls after the join handle was taken are no-ops; `Drop` calls this too).
/// Never relies on `WM_QUIT` or `PostThreadMessageW`: the message loop waits on
/// the stop event itself via `MsgWaitForMultipleObjectsEx`, so signaling the
/// event alone wakes it. The join is bounded ([`HOOK_STOP_TIMEOUT`]): a thread
/// stuck in teardown is detached, and its RAII teardown releases `HOOK_ACTIVE`
/// and signals `done_event` when it eventually exits.
pub(crate) fn stop_mouse_hook(hook: &mut MouseHook) {
    if let Some(join) = hook.join.take() {
        hook.stop_event.signal();
        let deadline = Instant::now() + HOOK_STOP_TIMEOUT;
        while !hook.done_event.is_signaled() && !join.is_finished() && Instant::now() < deadline {
            thread::sleep(HOOK_STOP_POLL);
        }
        if hook.done_event.is_signaled() || join.is_finished() {
            let _ = join.join();
        }
        // Otherwise the join handle is dropped here (detached); the hook
        // thread's teardown guard clears HOOK_ACTIVE and signals done_event.
        hook.thread_id = 0;
        hook.hwnd = 0;
    }
}

impl Drop for MouseHook {
    fn drop(&mut self) {
        stop_mouse_hook(self);
    }
}

// ---------------------------------------------------------------------------
// Wheel emission
// ---------------------------------------------------------------------------

/// Inject a wheel event at the current cursor position with `SendInput`.
///
/// `mouseData` carries the signed delta (`delta as u32` = sign-extended i32);
/// `dwExtraInfo` is [`WHEEL_MARKER`] so the hook can recognize our own output.
/// Returns true when `SendInput` reported exactly one inserted event.
pub fn emit_wheel(axis: Axis, delta: i32) -> bool {
    let flags = match axis {
        Axis::Vertical => MOUSEEVENTF_WHEEL,
        Axis::Horizontal => MOUSEEVENTF_HWHEEL,
    };
    let input = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: delta as u32,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: WHEEL_MARKER,
            },
        },
    };
    // SAFETY: one fully initialised INPUT (CBUFFER size passed explicitly);
    // SendInput only reads the slice.
    let sent = unsafe { SendInput(&[input], size_of::<INPUT>() as i32) };
    sent == 1
}

/// Pure mask -> virtual-key mapping for [`emit_wheel_neutralized`]: returns
/// the virtual keys of the modifiers that are both requested by `modifier_mask`
/// and currently physically down, in a stable order (Ctrl, Alt, Shift).
fn neutralized_modifier_vks(
    modifier_mask: u32,
    ctrl_down: bool,
    alt_down: bool,
    shift_down: bool,
) -> Vec<u16> {
    let mut vks = Vec::with_capacity(3);
    if modifier_mask & crate::NEUTRALIZE_CTRL != 0 && ctrl_down {
        vks.push(VK_CONTROL.0);
    }
    if modifier_mask & crate::NEUTRALIZE_ALT != 0 && alt_down {
        vks.push(VK_MENU.0);
    }
    if modifier_mask & crate::NEUTRALIZE_SHIFT != 0 && shift_down {
        vks.push(VK_SHIFT.0);
    }
    vks
}

/// One fully initialised keyboard `INPUT` for `vk` (key-up or key-down).
fn keyboard_input(vk: u16, key_up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(vk),
                wScan: 0,
                dwFlags: if key_up {
                    KEYEVENTF_KEYUP
                } else {
                    Default::default()
                },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// Inject a wheel event like [`emit_wheel`], temporarily releasing the
/// physically-held modifiers selected by `modifier_mask`
/// ([`crate::NEUTRALIZE_CTRL`], [`crate::NEUTRALIZE_ALT`],
/// [`crate::NEUTRALIZE_SHIFT`]): key-up for each released modifier, then the
/// wheel, then key-down for only the modifiers we released (best-effort, runs
/// even if the wheel `SendInput` fails). Returns true only when the wheel
/// `SendInput` reported exactly one inserted event.
pub fn emit_wheel_neutralized(axis: Axis, delta: i32, modifier_mask: u32) -> bool {
    let (ctrl, alt, shift, _win) = crate::current_modifier_state();
    let released = neutralized_modifier_vks(modifier_mask, ctrl, alt, shift);
    // Release only the masked modifiers that are actually down.
    for &vk in &released {
        let input = keyboard_input(vk, true);
        // SAFETY: one fully initialised INPUT; SendInput only reads the slice.
        let _ = unsafe { SendInput(&[input], size_of::<INPUT>() as i32) };
    }
    let flags = match axis {
        Axis::Vertical => MOUSEEVENTF_WHEEL,
        Axis::Horizontal => MOUSEEVENTF_HWHEEL,
    };
    let wheel = INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx: 0,
                dy: 0,
                mouseData: delta as u32,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: WHEEL_MARKER,
            },
        },
    };
    // SAFETY: one fully initialised INPUT; SendInput only reads the slice.
    let sent = unsafe { SendInput(&[wheel], size_of::<INPUT>() as i32) };
    // Restore the modifiers we released even if the wheel send failed.
    for &vk in &released {
        let input = keyboard_input(vk, false);
        // SAFETY: one fully initialised INPUT; SendInput only reads the slice.
        let _ = unsafe { SendInput(&[input], size_of::<INPUT>() as i32) };
    }
    sent == 1
}

/// Alternative delivery: post `WM_MOUSEWHEEL` / `WM_MOUSEHWHEEL` directly to an
/// HWND (best-effort fallback; bypasses the low-level hook). `wParam` high word
/// is the signed delta, `lParam` packs the current cursor position in screen
/// coordinates.
pub fn emit_wheel_post(hwnd: isize, axis: Axis, delta: i32) -> bool {
    if hwnd == 0 {
        return false;
    }
    let (x, y) = crate::apps::cursor_position();
    let msg = match axis {
        Axis::Vertical => WM_MOUSEWHEEL,
        Axis::Horizontal => WM_MOUSEHWHEEL,
    };
    let wparam = (((delta as i16) as u16) as usize) << 16;
    let lparam = ((x as u16 as u32) | ((y as u16 as u32) << 16)) as isize;
    // SAFETY: plain PostMessageW of a documented wheel message; no pointers.
    unsafe {
        PostMessageW(
            Some(HWND(hwnd as *mut c_void)),
            msg,
            WPARAM(wparam),
            LPARAM(lparam),
        )
        .is_ok()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;
    use windows::Win32::UI::WindowsAndMessaging::{IsWindow, PostThreadMessageW, WM_NULL};

    /// Serializes the two tests that use the process-wide
    /// `TEST_PANIC_IN_TARGET_RESOLUTION` seam.
    static TARGET_RESOLUTION_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());
    /// Serializes tests that spawn the process-wide single mouse hook
    /// (`HOOK_ACTIVE` allows only one at a time).
    static HOOK_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn neutralized_modifier_vks_maps_contract_bits_and_down_state() {
        assert_eq!(
            (
                crate::NEUTRALIZE_CTRL,
                crate::NEUTRALIZE_ALT,
                crate::NEUTRALIZE_SHIFT
            ),
            (1, 2, 4),
            "public neutralization mask bits must match the contract"
        );
        // Nothing requested -> nothing released, even when all are down.
        assert!(neutralized_modifier_vks(0, true, true, true).is_empty());
        // Unknown bits are ignored.
        assert!(neutralized_modifier_vks(0x8, true, true, true).is_empty());
        // Each bit selects its virtual key only when that modifier is down.
        assert_eq!(
            neutralized_modifier_vks(crate::NEUTRALIZE_CTRL, true, true, true),
            vec![VK_CONTROL.0]
        );
        assert_eq!(
            neutralized_modifier_vks(crate::NEUTRALIZE_ALT, false, true, true),
            vec![VK_MENU.0]
        );
        assert_eq!(
            neutralized_modifier_vks(crate::NEUTRALIZE_SHIFT, false, false, true),
            vec![VK_SHIFT.0]
        );
        // Masked but not physically down -> not released.
        assert!(neutralized_modifier_vks(crate::NEUTRALIZE_CTRL, false, true, true).is_empty());
        // Combined mask returns a stable Ctrl, Alt, Shift order.
        assert_eq!(
            neutralized_modifier_vks(
                crate::NEUTRALIZE_CTRL | crate::NEUTRALIZE_ALT | crate::NEUTRALIZE_SHIFT,
                true,
                true,
                true
            ),
            vec![VK_CONTROL.0, VK_MENU.0, VK_SHIFT.0]
        );
        assert_eq!(
            neutralized_modifier_vks(
                crate::NEUTRALIZE_CTRL | crate::NEUTRALIZE_ALT | crate::NEUTRALIZE_SHIFT,
                false,
                true,
                true
            ),
            vec![VK_MENU.0, VK_SHIFT.0]
        );
        // Keyboard INPUT construction sets keyup/keydown flags correctly.
        let up = keyboard_input(VK_CONTROL.0, true);
        let down = keyboard_input(VK_CONTROL.0, false);
        // SAFETY: reading the union field we just initialised as keyboard INPUT.
        unsafe {
            assert_eq!(up.r#type, INPUT_KEYBOARD);
            assert_eq!(up.Anonymous.ki.wVk, VK_CONTROL);
            assert_eq!(up.Anonymous.ki.dwFlags, KEYEVENTF_KEYUP);
            assert_eq!(down.Anonymous.ki.dwFlags, Default::default());
        }
    }

    /// F-05: a panic in target resolution must be contained inside
    /// `mouse_hook_proc` (never unwind across the FFI boundary) and pass the
    /// event through; the marker-move fast path must stay intact.
    #[test]
    fn mouse_hook_proc_contains_resolution_panics_and_keeps_marker_fast_path() {
        let _serial = TARGET_RESOLUTION_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // A marker move (same-position diagnostic probe) is swallowed on the
        // cheap fast path without any target/device resolution.
        let marker_info = MSLLHOOKSTRUCT {
            pt: POINT { x: 10, y: 20 },
            mouseData: 0,
            flags: LLMHF_INJECTED,
            time: 0,
            dwExtraInfo: WHEEL_MARKER,
        };
        let marker = unsafe {
            mouse_hook_proc(
                0,
                WPARAM(WM_MOUSEMOVE as usize),
                LPARAM(&marker_info as *const MSLLHOOKSTRUCT as isize),
            )
        };
        assert_eq!(marker.0, 1, "marker move must be swallowed");

        // A non-marker wheel event with the forced panic in target resolution:
        // the panic is caught and the event is passed through, returning the
        // same value as a direct `CallNextHookEx` forward.
        let mut info = MSLLHOOKSTRUCT {
            pt: POINT { x: 10, y: 20 },
            mouseData: 120u32 << 16,
            flags: 0,
            time: 0,
            dwExtraInfo: 0,
        };
        let lparam = LPARAM(&mut info as *mut MSLLHOOKSTRUCT as isize);
        let wparam = WPARAM(WM_MOUSEWHEEL as usize);
        let expected = unsafe { CallNextHookEx(None, 0, wparam, lparam) };
        TEST_PANIC_IN_TARGET_RESOLUTION.store(true, Ordering::SeqCst);
        let passed_through = unsafe { mouse_hook_proc(0, wparam, lparam) };
        assert!(
            !TEST_PANIC_IN_TARGET_RESOLUTION.load(Ordering::SeqCst),
            "forced target-resolution panic must have been injected"
        );
        assert_eq!(
            passed_through.0, expected.0,
            "a panicking resolution must pass the event through"
        );

        // Normal non-marker resolution still works after the caught panic.
        let normal = unsafe { mouse_hook_proc(0, wparam, lparam) };
        assert_eq!(
            normal.0, expected.0,
            "normal non-marker wheel event must pass through when no callback is installed"
        );
    }

    /// P2-2: foreign injected non-marker events keep the cheap fields but skip
    /// the expensive target/process resolution (the runtime discards them by
    /// default and resolves the cursor target itself under `--allow-injected`).
    #[test]
    fn injected_non_marker_wheel_skips_target_resolution_but_reports_cheap_fields() {
        let _serial = TARGET_RESOLUTION_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let captured = Rc::new(RefCell::new(None));
        let capture = Rc::clone(&captured);
        HOOK_CALLBACK.with(|cell| {
            *cell.borrow_mut() = Some(Box::new(move |event: RawWheelEvent| {
                *capture.borrow_mut() = Some(event);
                false
            }));
        });
        // If the injected path still ran target resolution, this seam would
        // panic (caught by the hook guard) and the callback would never run.
        TEST_PANIC_IN_TARGET_RESOLUTION.store(true, Ordering::SeqCst);
        let info = MSLLHOOKSTRUCT {
            pt: POINT { x: 123, y: 456 },
            mouseData: 120u32 << 16,
            flags: LLMHF_INJECTED,
            time: 0,
            dwExtraInfo: 0,
        };
        let wparam = WPARAM(WM_MOUSEWHEEL as usize);
        let lparam = LPARAM(&info as *const MSLLHOOKSTRUCT as isize);
        let expected = unsafe { CallNextHookEx(None, 0, wparam, lparam) };
        let result = unsafe { mouse_hook_proc(0, wparam, lparam) };
        let still_set = TEST_PANIC_IN_TARGET_RESOLUTION.swap(false, Ordering::SeqCst);
        HOOK_CALLBACK.with(|cell| {
            cell.borrow_mut().take();
        });
        assert!(
            still_set,
            "target resolution (and its panic seam) must be skipped for injected non-marker events"
        );
        assert_eq!(
            result.0, expected.0,
            "callback returned false -> injected wheel passes through"
        );
        let event = captured
            .borrow_mut()
            .take()
            .expect("callback must see the injected wheel event");
        assert!(event.injected);
        assert!(
            event.target.is_none(),
            "injected non-marker event must not resolve a target"
        );
        assert_eq!(event.extra_info, 0);
        assert_eq!(event.axis, Axis::Vertical);
        assert_eq!((event.x, event.y, event.delta), (123, 456, 120));
    }

    #[test]
    fn forged_lifecycle_messages_do_not_stop_hook_host() {
        let _serial = HOOK_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let hook = spawn_mouse_hook(|_| false).expect("mouse hook must install");
        let hwnd = HWND(hook.hwnd as *mut c_void);
        let thread_id = hook.thread_id;
        assert_ne!(thread_id, 0, "hook thread id must be reported");
        assert_ne!(hook.hwnd, 0, "hook host hwnd must be reported");
        // SAFETY: plain window query on a live handle.
        assert!(unsafe { IsWindow(Some(hwnd)) }.as_bool());

        // A forged thread-queue WM_QUIT plus window-targeted WM_QUIT/WM_CLOSE/
        // WM_DESTROY and a command message must not terminate the hook thread
        // or destroy the Raw Input sink window.
        // SAFETY: plain Post* calls with valid handles/thread id.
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
            "forged WM_CLOSE/WM_DESTROY/WM_NCDESTROY must not destroy the hook host"
        );
        assert!(
            unsafe { PostThreadMessageW(thread_id, WM_NULL, WPARAM(0), LPARAM(0)) }.is_ok(),
            "hook thread must still be alive and pumping messages"
        );
        // The single-active guard is still held by the live hook thread.
        match spawn_mouse_hook(|_| false) {
            Err(e) => assert!(
                e.contains("already active"),
                "unexpected second-hook error: {e}"
            ),
            Ok(h2) => {
                h2.stop();
                panic!("hook thread must still be active after forged messages");
            }
        }

        // Normal stop still works: thread exits, window is destroyed, guard is
        // released for a reinstall.
        let t0 = Instant::now();
        hook.stop();
        assert!(
            t0.elapsed() < Duration::from_secs(2),
            "hook stop took {:?}",
            t0.elapsed()
        );
        // SAFETY: plain window/thread queries after stop.
        assert!(
            !unsafe { IsWindow(Some(hwnd)) }.as_bool(),
            "stop must destroy the hook host window"
        );
        assert!(
            unsafe { PostThreadMessageW(thread_id, WM_NULL, WPARAM(0), LPARAM(0)) }.is_err(),
            "hook thread must have exited after stop"
        );
        let h2 = spawn_mouse_hook(|_| false).expect("hook must reinstall after stop");
        assert_ne!(h2.thread_id, 0);
        h2.stop();
    }

    /// Hook stop/teardown hardening:
    /// * `stop()` wakes the message loop via the stop event itself
    ///   (`MsgWaitForMultipleObjectsEx`); no `PostThreadMessageW` is sent, so a
    ///   failed/blocked post can never hang stop.
    /// * A panic after readiness (test seam) still runs the RAII teardown
    ///   (unhook, Raw Input unregister, host-window destroy, callback clear)
    ///   and releases `HOOK_ACTIVE`, so a reinstall succeeds.
    #[test]
    fn hook_stop_uses_stop_event_and_panic_teardown_cleans_up() {
        let _serial = HOOK_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // 1) Stop latency with the stop event as the only wake-up.
        let hook = spawn_mouse_hook(|_| false).expect("mouse hook must install");
        let hwnd = HWND(hook.hwnd as *mut c_void);
        assert!(unsafe { IsWindow(Some(hwnd)) }.as_bool());
        let t0 = Instant::now();
        hook.stop();
        assert!(
            t0.elapsed() < Duration::from_secs(2),
            "stop must wake promptly from the stop event alone, took {:?}",
            t0.elapsed()
        );
        assert!(!unsafe { IsWindow(Some(hwnd)) }.as_bool());

        // 2) Panic after readiness: the teardown guard must unhook/unregister/
        //    destroy/clear and release HOOK_ACTIVE so the hook can reinstall.
        TEST_PANIC_AFTER_READY.store(true, Ordering::SeqCst);
        let hook = spawn_mouse_hook(|_| false).expect("hook with panic seam must install");
        let hwnd = HWND(hook.hwnd as *mut c_void);
        let deadline = Instant::now() + Duration::from_secs(3);
        while unsafe { IsWindow(Some(hwnd)) }.as_bool() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(5));
        }
        assert!(
            !unsafe { IsWindow(Some(hwnd)) }.as_bool(),
            "panic teardown must destroy the hook host window"
        );
        assert!(
            !TEST_PANIC_AFTER_READY.load(Ordering::SeqCst),
            "panic seam must have fired after readiness"
        );
        // Joining the panicked thread must not hang; the guard runs before the
        // thread exits and `ActiveGuard` releases HOOK_ACTIVE before join returns.
        hook.stop();
        let hook = spawn_mouse_hook(|_| false).expect("hook must reinstall after panic teardown");
        let hwnd = HWND(hook.hwnd as *mut c_void);
        assert!(unsafe { IsWindow(Some(hwnd)) }.as_bool());
        hook.stop();
        assert!(!unsafe { IsWindow(Some(hwnd)) }.as_bool());
    }

    /// Raw Input registration failure is propagated through
    /// `MouseHook::raw_input_registered()` (the hook itself still runs), and a
    /// subsequent successful spawn reports registration true again.
    #[test]
    fn raw_input_registration_status_is_exposed_and_forced_failure_is_reported() {
        let _serial = HOOK_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let hook = spawn_mouse_hook(|_| false).expect("mouse hook must install");
        assert!(hook.is_running(), "fresh hook must report running");
        assert!(
            hook.raw_input_registered(),
            "Raw Input sink must register normally"
        );
        hook.stop();

        TEST_FAIL_RAW_INPUT_REGISTER.store(true, Ordering::SeqCst);
        let hook = spawn_mouse_hook(|_| false)
            .expect("hook must install even when Raw Input registration fails");
        assert!(hook.is_running());
        assert!(
            !TEST_FAIL_RAW_INPUT_REGISTER.load(Ordering::SeqCst),
            "forced failure seam must have been consumed"
        );
        assert!(
            !hook.raw_input_registered(),
            "failed registration must be reported as false"
        );
        hook.stop();

        let hook = spawn_mouse_hook(|_| false).expect("hook must reinstall");
        assert!(
            hook.raw_input_registered(),
            "registration status must recover"
        );
        hook.stop();
    }

    /// PS-10-style: a slow hook startup must not block `spawn_mouse_hook`
    /// forever; on timeout the ready wait is bounded, the thread is detached,
    /// it cleans up its window/guard after its simulated slow phase, and a
    /// fresh hook can be installed afterwards.
    #[test]
    fn hook_ready_timeout_is_bounded_and_detached_thread_cleans_up() {
        let _serial = HOOK_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        struct ResetSlowReady;
        impl Drop for ResetSlowReady {
            fn drop(&mut self) {
                TEST_FORCE_SLOW_HOOK_READY_MS.store(0, Ordering::SeqCst);
            }
        }
        let _reset = ResetSlowReady;
        TEST_FORCE_SLOW_HOOK_READY_MS.store(2300, Ordering::SeqCst);
        let t0 = Instant::now();
        let err = match spawn_mouse_hook(|_| false) {
            Err(e) => e,
            Ok(h) => {
                h.stop();
                panic!("slow hook must time out instead of returning Ok");
            }
        };
        let elapsed = t0.elapsed();
        assert!(
            err.contains("did not report readiness"),
            "unexpected readiness error: {err}"
        );
        assert!(
            elapsed >= Duration::from_millis(1300) && elapsed < Duration::from_millis(2700),
            "ready wait must be bounded near {HOOK_READY_TIMEOUT:?}, took {elapsed:?}"
        );

        // Wait for the detached thread's simulated slow phase to end and its
        // teardown guard to release HOOK_ACTIVE, then verify a fresh spawn.
        TEST_FORCE_SLOW_HOOK_READY_MS.store(0, Ordering::SeqCst);
        let deadline = Instant::now() + Duration::from_secs(3);
        let hook = loop {
            match spawn_mouse_hook(|_| false) {
                Ok(h) => break h,
                Err(e) if Instant::now() < deadline => {
                    assert!(
                        e.contains("already active"),
                        "unexpected spawn error while waiting for detached cleanup: {e}"
                    );
                    thread::sleep(Duration::from_millis(20));
                }
                Err(e) => panic!("hook must reinstall after timed-out host cleanup: {e}"),
            }
        };
        assert!(hook.is_running());
        hook.stop();
    }

    /// The probe move must land on the exact same pixel: ceiling-normalised
    /// coordinates survive either a truncating or a rounding inverse mapping
    /// on the virtual desktop (including monitors with negative origins).
    #[test]
    fn probe_move_coordinates_round_trip_to_same_pixel() {
        let layouts = [
            (0, 0, 3840, 2160),
            (0, 0, 2194, 1234),
            (-1920, 0, 5760, 2160),
            (0, -1080, 3840, 3240),
            (-1280, -200, 5120, 1440),
        ];
        for (left, top, width, height) in layouts {
            let xs = [
                left,
                left + 1,
                left + width / 2,
                left + width - 2,
                left + width - 1,
            ];
            let ys = [
                top,
                top + 1,
                top + height / 2,
                top + height - 2,
                top + height - 1,
            ];
            for (i, &x) in xs.iter().enumerate() {
                let y = ys[i];
                let (nx, ny) = absolute_virtual_desktop_coords(x, y, left, top, width, height);
                assert!((0..=65535).contains(&nx));
                assert!((0..=65535).contains(&ny));
                // Truncating and rounding inverse mappings must both hit the
                // original pixel (never one below/above).
                let trunc_x = left + (i64::from(nx) * i64::from(width - 1) / 65535) as i32;
                let round_x =
                    left + (f64::from(nx) * f64::from(width - 1) / 65535.0).round() as i32;
                let trunc_y = top + (i64::from(ny) * i64::from(height - 1) / 65535) as i32;
                let round_y =
                    top + (f64::from(ny) * f64::from(height - 1) / 65535.0).round() as i32;
                assert_eq!(trunc_x, x, "trunc x layout={left},{top},{width},{height}");
                assert_eq!(round_x, x, "round x layout={left},{top},{width},{height}");
                assert_eq!(trunc_y, y, "trunc y layout={left},{top},{width},{height}");
                assert_eq!(round_y, y, "round y layout={left},{top},{width},{height}");
            }
            // Exact endpoints and a 1-pixel/degenerate span.
            assert_eq!(
                absolute_virtual_desktop_coords(left, top, left, top, width, height),
                (0, 0)
            );
            assert_eq!(
                absolute_virtual_desktop_coords(
                    left + width - 1,
                    top + height - 1,
                    left,
                    top,
                    width,
                    height
                ),
                (65535, 65535)
            );
        }
        assert_eq!(
            absolute_virtual_desktop_coords(10, 20, 10, 20, 1, 1),
            (0, 0)
        );
        assert_eq!(
            absolute_virtual_desktop_coords(-5, -5, 0, 0, 100, 100),
            (0, 0)
        );
        assert_eq!(
            absolute_virtual_desktop_coords(200, 200, 0, 0, 100, 100),
            (65535, 65535)
        );
    }
}
