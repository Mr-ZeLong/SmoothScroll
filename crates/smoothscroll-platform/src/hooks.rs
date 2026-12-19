//! Low-level mouse hook (`WH_MOUSE_LL`) thread + wheel event emission.
//!
//! The hook is installed on a dedicated thread that owns a hidden top-level
//! window and pumps messages. The hidden window is also the Raw Input sink
//! (`RIDEV_INPUTSINK`) used to track the last device (key + touchpad flag).
//!
//! The hook callback resolves the target window/process (cached, lazily) and
//! modifiers/device for physical and foreign injected events; our own
//! `WHEEL_MARKER` frames skip that work and carry only the cheap fields. It then
//! asks the user closure whether to swallow the event, and returns `1` to
//! swallow or `CallNextHookEx` to pass it through. If the closure panics, the
//! event is passed through (never let a panic cross the FFI boundary).

use std::cell::RefCell;
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, SendInput, INPUT, INPUT_0, INPUT_MOUSE, MOUSEEVENTF_ABSOLUTE,
    MOUSEEVENTF_HWHEEL, MOUSEEVENTF_MOVE, MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEINPUT,
    VK_CONTROL, VK_MENU, VK_SHIFT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetCursorPos,
    GetMessageW, GetSystemMetrics, PostMessageW, PostThreadMessageW, SetWindowsHookExW,
    TranslateMessage, UnhookWindowsHookEx, LLMHF_INJECTED, LLMHF_LOWER_IL_INJECTED, MSG,
    MSLLHOOKSTRUCT, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN,
    WH_MOUSE_LL, WINDOW_EX_STYLE, WM_INPUT, WM_MOUSEHWHEEL, WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_QUIT,
    WNDCLASSEXW, WS_OVERLAPPED,
};

use crate::util::{init_dpi_awareness, register_window_class, wide};
use crate::{MouseHook, RawWheelEvent, WHEEL_MARKER};
use smoothscroll_core::routing::{Axis, Modifiers};

const HOOK_WINDOW_CLASS: &str = "SmoothScrollHookHostNative";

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

struct ActiveGuard;
impl Drop for ActiveGuard {
    fn drop(&mut self) {
        HOOK_ACTIVE.store(false, Ordering::SeqCst);
    }
}

thread_local! {
    /// User callback for the hook thread. `try_borrow` in the hook proc keeps a
    /// re-entrant event (e.g. callback pumps messages) from panicking.
    static HOOK_CALLBACK: RefCell<Option<Box<dyn Fn(RawWheelEvent) -> bool>>> = const { RefCell::new(None) };
}

// ---------------------------------------------------------------------------
// Hook thread
// ---------------------------------------------------------------------------

/// Window proc for the hook thread's hidden window: only `WM_INPUT` matters
/// (Raw Input sink); everything else goes to `DefWindowProcW`.
unsafe extern "system" fn hook_host_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_INPUT {
        // A panic in raw-input classification must not unwind across the FFI
        // boundary; drop the report and keep the message pump alive.
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            crate::input::note_raw_input(lparam);
        }));
    }
    // SAFETY: DefWindowProcW is the documented default handler (and is required
    // for WM_INPUT cleanup).
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

fn key_down(vk: i32) -> bool {
    // SAFETY: GetAsyncKeyState takes a virtual-key code and has no preconditions.
    unsafe { (GetAsyncKeyState(vk) as u16 & 0x8000) != 0 }
}

/// Read the modifiers routing and quick-scroll care about. `win` is always
/// `false`: the Windows key is not a routing/quick-scroll modifier (hotkey
/// parsing and the probe read `Modifiers.win`/Win state through their own
/// paths), so skipping `VK_LWIN`/`VK_RWIN` saves two `GetAsyncKeyState` calls
/// per physical wheel event. The `Modifiers.win` field stays part of the API.
fn read_modifiers() -> Modifiers {
    Modifiers {
        ctrl: key_down(VK_CONTROL.0 as i32),
        alt: key_down(VK_MENU.0 as i32),
        shift: key_down(VK_SHIFT.0 as i32),
        win: false,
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
            return LRESULT(1);
        }
        return pass_through();
    }
    if msg != WM_MOUSEWHEEL && msg != WM_MOUSEHWHEEL {
        return pass_through();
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
    // Physical events and foreign injected events (e.g. `--allow-injected`
    // synthetic tests) still get full routing metadata.
    let own_marker = info.dwExtraInfo == WHEEL_MARKER;
    let (target, device_key, touchpad_device, modifiers) = if own_marker {
        (None, None, false, Modifiers::default())
    } else {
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

    if swallow {
        // Returning non-zero swallows the event.
        LRESULT(1)
    } else {
        pass_through()
    }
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
    loop {
        if hook_event_count() != baseline {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        thread::sleep(Duration::from_millis(2));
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
/// This helper is for the platform probe/tests only. The runtime does **not**
/// call it: synthetic input resets the Windows idle timer (so a periodic probe
/// would keep the machine awake), and older wheel-based versions were visible
/// to apps (fullscreen video players map wheel to volume). Runtime hook
/// liveness uses physical Raw Input activity vs [`hook_event_count`] instead
/// (`raw_mouse_activity_count`), so nothing is injected while idle.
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

fn run_hook_thread<F>(on_event: F, ready_tx: mpsc::Sender<Result<u32, String>>)
where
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

        let class_w = wide(HOOK_WINDOW_CLASS);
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
        let _ = crate::input::register_input(hwnd);

        let hhook = match SetWindowsHookExW(WH_MOUSE_LL, Some(mouse_hook_proc), Some(hinst), 0) {
            Ok(h) if !h.0.is_null() => h,
            Ok(_) => {
                let _ = crate::input::unregister_input();
                let _ = DestroyWindow(hwnd);
                let _ = ready_tx.send(Err(
                    "SetWindowsHookExW(WH_MOUSE_LL) returned NULL".to_owned()
                ));
                return;
            }
            Err(e) => {
                let _ = crate::input::unregister_input();
                let _ = DestroyWindow(hwnd);
                let _ = ready_tx.send(Err(format!(
                    "SetWindowsHookExW(WH_MOUSE_LL) failed: {}",
                    e.message()
                )));
                return;
            }
        };

        // Install the callback before announcing readiness (the hook is already
        // live, so a callback could arrive immediately).
        HOOK_CALLBACK.with(|cell| {
            *cell.borrow_mut() = Some(Box::new(on_event));
        });

        let thread_id = GetCurrentThreadId();
        if ready_tx.send(Ok(thread_id)).is_err() {
            // Parent vanished while starting up: clean up immediately.
            let _ = UnhookWindowsHookEx(hhook);
            let _ = crate::input::unregister_input();
            let _ = DestroyWindow(hwnd);
            HOOK_CALLBACK.with(|cell| {
                cell.borrow_mut().take();
            });
            return;
        }

        // Message pump: required for WH_MOUSE_LL callbacks and for WM_INPUT.
        let mut msg = MSG::default();
        loop {
            let ret = GetMessageW(&mut msg, None, 0, 0);
            if ret.0 == 0 || ret.0 == -1 {
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        // Teardown: unhook first so no further callbacks can run, then remove
        // raw input and destroy the host window.
        let _ = UnhookWindowsHookEx(hhook);
        crate::input::unregister_input();
        let _ = DestroyWindow(hwnd);
        HOOK_CALLBACK.with(|cell| {
            cell.borrow_mut().take();
        });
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
    let (ready_tx, ready_rx) = mpsc::channel::<Result<u32, String>>();
    let join = match thread::Builder::new()
        .name("smoothscroll-mouse-hook".to_owned())
        .spawn(move || {
            let _guard = ActiveGuard;
            run_hook_thread(on_event, ready_tx);
        }) {
        Ok(j) => j,
        Err(e) => {
            HOOK_ACTIVE.store(false, Ordering::SeqCst);
            return Err(format!("failed to spawn mouse hook thread: {e}"));
        }
    };

    match ready_rx.recv() {
        Ok(Ok(thread_id)) => Ok(MouseHook {
            thread_id,
            join: Some(join),
        }),
        Ok(Err(e)) => {
            let _ = join.join();
            HOOK_ACTIVE.store(false, Ordering::SeqCst);
            Err(e)
        }
        Err(_) => {
            let _ = join.join();
            HOOK_ACTIVE.store(false, Ordering::SeqCst);
            Err("mouse hook thread exited before reporting readiness".to_owned())
        }
    }
}

/// Post `WM_QUIT` to the hook thread and join it. Idempotent (subsequent calls
/// after the join handle was taken are no-ops; `Drop` calls this too).
pub(crate) fn stop_mouse_hook(hook: &mut MouseHook) {
    if let Some(join) = hook.join.take() {
        if hook.thread_id != 0 {
            // SAFETY: PostThreadMessageW to a thread's queue; failure means the
            // thread already exited (join below then returns immediately).
            let _ = unsafe { PostThreadMessageW(hook.thread_id, WM_QUIT, WPARAM(0), LPARAM(0)) };
        }
        let _ = join.join();
        hook.thread_id = 0;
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
    use super::absolute_virtual_desktop_coords;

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
