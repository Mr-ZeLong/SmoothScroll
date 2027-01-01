//! Global hotkey service on a dedicated thread.
//!
//! The accelerator is registered **window-scoped** on a hidden message-only
//! control window with a random per-launch class name and title
//! (`RegisterHotKey(Some(hwnd), random_id, …)`), so a legitimate `WM_HOTKEY`
//! targets that window with `wParam == id` and `lParam == (vk << 16) |
//! modifiers`. [`hotkey_wndproc_inner`] accepts it only when id, virtual-key
//! code *and* modifier bits all match the live registration; wrong-id /
//! wrong-vk / wrong-modifier window posts and every thread-queue `WM_HOTKEY`
//! (`PostThreadMessage`) are ignored. The same hidden window is the synchronous
//! control channel for `HotkeyService::set` (`SendMessageW` with a per-request
//! cookie; the request payload stays in a mutex-protected slot). The host's
//! stop event — not a queued `WM_QUIT` — is the only way to stop the thread.
//!
//! The random class and title mean the host cannot be found by a fixed name and
//! is not enumerated by `EnumWindows`; like any message-only window it can
//! still be located by a same-integrity process that walks `HWND_MESSAGE`
//! children (`FindWindowExW`). Besides validating id + vk + modifier bits, a
//! matched message must pass a physical key-state check ([`physical_chord_held`]):
//! the registered modifiers (or the bare F-key itself) must be physically down
//! at handling time. A process that finds the HWND can therefore no longer
//! toggle smoothing by brute-forcing the 16-bit application id with forged
//! `PostMessage`/`PostThreadMessage` posts while the user is idle. The remaining
//! residual is a same-integrity process injecting the *real* chord with
//! `SendInput` — that is real input by design, indistinguishable from the user
//! pressing the hotkey (and such input also passes the key-state check).

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicI32, AtomicU32, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetTickCount;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, GetLastInputInfo, RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS,
    LASTINPUTINFO, MOD_ALT, MOD_CONTROL, MOD_NOREPEAT, MOD_SHIFT, MOD_WIN,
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
/// fixed id (or a fixed, findable host window) would let another process
/// toggle smoothing; the random id is never published and the host window is a
/// message-only window with a random per-launch class.
fn random_hotkey_id() -> i32 {
    ((random_icon_id() % 0xBFFE) as i32) + 1
}
/// Modifier bits validated in the low word of a window-targeted `WM_HOTKEY`
/// `lParam` (ctrl/alt/shift/win). `MOD_NOREPEAT` is a registration-only flag
/// and is masked out, so validation accepts the message whether or not Windows
/// echoes it in the low word.
const HOTKEY_MOD_MASK: u32 = MOD_ALT.0 | MOD_CONTROL.0 | MOD_SHIFT.0 | MOD_WIN.0;

/// Identity of the live hotkey chord validated on every `WM_HOTKEY`: the
/// random id is matched via `wParam`, the virtual key via the high word of
/// `lParam`, and the modifier bits via the low word.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct HotkeyMatch {
    vk: u32,
    mods: u32,
}

/// Registration modifiers (`MOD_NOREPEAT` + chord) and the chord's match bits
/// (the four ctrl/alt/shift/win bits, without `MOD_NOREPEAT`).
fn chord_modifiers(parsed: &ParsedHotkey) -> (HOT_KEY_MODIFIERS, u32) {
    let mut mods = MOD_NOREPEAT;
    let mut match_mods = 0u32;
    if parsed.ctrl {
        mods |= MOD_CONTROL;
        match_mods |= MOD_CONTROL.0;
    }
    if parsed.alt {
        mods |= MOD_ALT;
        match_mods |= MOD_ALT.0;
    }
    if parsed.shift {
        mods |= MOD_SHIFT;
        match_mods |= MOD_SHIFT.0;
    }
    if parsed.win {
        mods |= MOD_WIN;
        match_mods |= MOD_WIN.0;
    }
    (mods, match_mods & HOTKEY_MOD_MASK)
}
/// Internal message: `wParam` carries a numeric request cookie; the request
/// payload lives in `HOTKEY_REQUEST` (never in a window-message pointer, so a
/// forged or stale message cannot make us dereference caller memory). It is a
/// `WM_APP`-range message (above `WM_USER`), so UIPI blocks it from lower
/// integrity processes; the cookie authenticates same-integrity/posted copies.
const HOTKEY_SET_MESSAGE: u32 = WM_APP + 0x61;
/// Timeout for the synchronous hotkey update round-trip.
const HOTKEY_SET_TIMEOUT_MS: u32 = 2000;
/// How long `spawn_hotkey` waits for the host thread to report its control
/// window. The pre-ready work is local (`GetModuleHandleW` / class registration
/// / `CreateWindowExW(HWND_MESSAGE)`), so this is generous; it only stops a
/// wedged window creation from blocking runtime startup forever. On timeout the
/// thread is detached with its stop event already signaled: if it later reaches
/// its ready send, the send fails (the receiver was dropped) and it unregisters/
/// destroys its window on the way out (PS-10, mirrors the tray handshake).
const HOTKEY_READY_TIMEOUT: Duration = Duration::from_millis(1500);
/// Upper bound for `stop_hotkey`'s wait before detaching a wedged hotkey
/// thread (mirrors tray/pacer).
const HOTKEY_STOP_TIMEOUT: Duration = Duration::from_millis(2000);
/// Poll interval while `stop_hotkey` waits for the thread to finish.
const HOTKEY_STOP_POLL: Duration = Duration::from_millis(2);
/// Recent physical input window: if `GetLastInputInfo` reports user input
/// within this many milliseconds, a matched `WM_HOTKEY` is accepted even when
/// the registered modifiers/trigger key are no longer down at handling time
/// (Sticky Keys, On-Screen Keyboard, very fast taps).
const RECENT_INPUT_WINDOW_MS: u32 = 250;

struct HotkeyState {
    /// Hidden message-only control window (random per-launch class; not found
    /// by `FindWindowW`/`EnumWindows`; the `WM_HOTKEY` and `set` target).
    hwnd: HWND,
    events: Sender<()>,
    /// Shared current active hotkey id used for `RegisterHotKey` and
    /// `WM_HOTKEY` matching; swapped on a successful registration change.
    hotkey_id: Arc<AtomicI32>,
    registered: bool,
    /// Virtual-key code + modifier bits of the currently registered
    /// accelerator; a window-targeted `WM_HOTKEY` must carry both (and the id)
    /// to be accepted.
    registered_match: Option<HotkeyMatch>,
    /// Accelerator currently registered (None when disabled).
    current: Option<String>,
}

impl HotkeyState {
    /// True when `WM_HOTKEY(id, vk, low-word modifiers)` matches the live
    /// registration exactly (id, virtual key, and modifier bits — with
    /// `MOD_NOREPEAT` masked out).
    fn matches(&self, id: i32, vk: u32, low_word_mods: u32) -> bool {
        self.registered
            && self.hotkey_id.load(Ordering::Acquire) == id
            && self
                .registered_match
                .is_some_and(|m| m.vk == vk && (low_word_mods & HOTKEY_MOD_MASK) == m.mods)
    }
}

/// Pure recent-input predicate: true when `last_tick` is within `window_ms`
/// behind `now_tick` (wrapping-safe across the 49.7-day tick wrap).
fn input_recent(last_tick: u32, now_tick: u32, window_ms: u32) -> bool {
    now_tick.wrapping_sub(last_tick) <= window_ms
}

/// True when the session reports physical user input within
/// [`RECENT_INPUT_WINDOW_MS`] (via `GetLastInputInfo`). Returns false if the
/// query fails; idle time beyond the window is rejected.
fn recent_physical_input() -> bool {
    let mut info = LASTINPUTINFO {
        cbSize: size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    // SAFETY: `info` is a correctly sized LASTINPUTINFO out-struct.
    if !unsafe { GetLastInputInfo(&mut info) }.as_bool() {
        return false;
    }
    // SAFETY: GetTickCount has no preconditions.
    let now = unsafe { GetTickCount() };
    input_recent(info.dwTime, now, RECENT_INPUT_WINDOW_MS)
}

/// Physical key-state confirmation for a matched `WM_HOTKEY`.
///
/// A window-targeted `WM_HOTKEY` can be forged by any process that finds this
/// message-only host (random class/title raise the bar, `FindWindowExW` can
/// still enumerate `HWND_MESSAGE` children) and brute-forces the 16-bit
/// application id. Such a post arrives while the user is *not* pressing the
/// chord; confirming the physical key state closes that path:
///
/// * **Modified chord** (`required_mods != 0`): every registered modifier must
///   be physically down (`ctrl`/`alt`/`shift`/`win` from
///   [`crate::current_modifier_state`]); extra modifiers are allowed (matching
///   the lead/RegisterHotKey contract). The main key itself is not required to
///   still be down when the message is processed — users often release the
///   trigger key before the hotkey thread runs, and the modifiers are what a
///   fast tap holds longest.
/// * **Bare F-key chord** (`required_mods == 0`; the only modifier-less
///   accelerators `parse_hotkey` accepts): the virtual key itself must be
///   physically down (`key_down` from `GetAsyncKeyState(vk) & 0x8000`).
///
/// `recent_input` is true when `GetLastInputInfo` reports physical user input
/// within [`RECENT_INPUT_WINDOW_MS`]. It is an additional acceptance path so
/// Sticky Keys / On-Screen Keyboard / very fast taps (where the modifiers or
/// trigger key have already been injected/released by the time the message is
/// handled) are not rejected; a forged post while the user is idle remains
/// rejected.
///
/// `MOD_NOREPEAT` (registration-only) and any unknown bits in `required_mods`
/// are masked out. A real chord injected with `SendInput` (the probe's trigger)
/// is real input and passes while the keys are held; a forged `PostMessage`
/// while no chord is held and no recent input exists is rejected.
fn physical_chord_held(
    required_mods: u32,
    ctrl: bool,
    alt: bool,
    shift: bool,
    win: bool,
    key_down: bool,
    recent_input: bool,
) -> bool {
    if recent_input {
        return true;
    }
    let required = required_mods & HOTKEY_MOD_MASK;
    if required == 0 {
        return key_down;
    }
    let needs = |bit: u32, down: bool| required & bit == 0 || down;
    needs(MOD_CONTROL.0, ctrl)
        && needs(MOD_ALT.0, alt)
        && needs(MOD_SHIFT.0, shift)
        && needs(MOD_WIN.0, win)
}

/// Test seam: bypass [`physical_chord_held`] so the forged/window-message tests
/// can post `WM_HOTKEY` without synthesizing real keyboard input. Never
/// compiled into non-test builds; the real-input path has its own check.
#[cfg(test)]
static HOTKEY_TEST_BYPASS_PHYSICAL: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

thread_local! {
    static HOTKEY_STATE: RefCell<Option<HotkeyState>> = const { RefCell::new(None) };
    /// True only while this thread is tearing down its own control window:
    /// lets the real `WM_NCDESTROY` reach `DefWindowProcW` while a forged
    /// posted `WM_NCDESTROY` is ignored.
    static HOTKEY_HOST_TEARDOWN: Cell<bool> = const { Cell::new(false) };
}

/// Test seam: delay the host thread's readiness report so the bounded
/// `spawn_hotkey` handshake (PS-10) can be exercised without a wedged window
/// creation. Never compiled into non-test builds.
#[cfg(test)]
static FORCE_SLOW_READY_MS: AtomicU64 = AtomicU64::new(0);

/// In-flight `HotkeyService::set` request. `set_hotkey` stores it, sends only
/// the cookie in `wParam`, and reads the result back after the message returns.
struct PendingHotkeySet {
    cookie: u64,
    accelerator: String,
    result: Option<Result<(), String>>,
    /// Set under `HOTKEY_REQUEST` when the caller's `SendMessageTimeout`
    /// expired and reported failure; the wndproc must skip such a request so
    /// it can never apply a change after failure was reported.
    cancelled: bool,
}

static HOTKEY_REQUEST: Mutex<Option<PendingHotkeySet>> = Mutex::new(None);
static NEXT_HOTKEY_COOKIE: AtomicU64 = AtomicU64::new(0x5343_0000_0000_0001);

/// Register `parsed` on `hwnd` (the hotkey thread's hidden message-only
/// control window) with `hotkey_id`. `RegisterHotKey(Some(hwnd), …)` delivers
/// `WM_HOTKEY` to that window (not the thread queue), so the window proc can
/// validate id, virtual key and modifier bits before emitting an event.
fn register_parsed(hwnd: HWND, hotkey_id: i32, parsed: &ParsedHotkey) -> windows::core::Result<()> {
    let (mods, _) = chord_modifiers(parsed);
    // SAFETY: called on the hotkey thread for its own hidden window; `vk` is a
    // virtual-key code (A-Z, 0-9, F1-F24, named keys) validated by parse_hotkey.
    unsafe { RegisterHotKey(Some(hwnd), hotkey_id, mods, parsed.vk) }
}

fn unregister_on_thread(state: &mut HotkeyState) {
    // SAFETY: window-scoped hotkey on the owning (hotkey) thread's own window;
    // unregistering an absent id is harmless.
    unsafe {
        let _ = UnregisterHotKey(Some(state.hwnd), state.hotkey_id.load(Ordering::Acquire));
    }
    state.registered = false;
    state.registered_match = None;
    state.current = None;
}

/// Documented application hotkey id range (`0xBFFF` max).
const HOTKEY_ID_MIN: i32 = 1;
const HOTKEY_ID_MAX: i32 = 0xBFFF;

/// Deterministic fallback when the random attempts collide with `avoid`: stay
/// strictly inside `1..=0xBFFF` and distinct from `avoid` (so `avoid == 0xBFFF`
/// wraps to `1`, never `0xC000`).
fn fallback_hotkey_id(avoid: i32) -> i32 {
    if (HOTKEY_ID_MIN..HOTKEY_ID_MAX).contains(&avoid) {
        avoid + 1
    } else {
        HOTKEY_ID_MIN
    }
}

/// A fresh random hotkey id distinct from `avoid` (the currently active id),
/// so the replacement registration can be created while the old one remains
/// active.
fn fresh_hotkey_id(avoid: i32) -> i32 {
    for _ in 0..16 {
        let id = random_hotkey_id();
        if id != avoid {
            return id;
        }
    }
    fallback_hotkey_id(avoid)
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
    let (_, match_mods) = chord_modifiers(&parsed);
    let match_spec = HotkeyMatch {
        vk: parsed.vk,
        mods: match_mods,
    };
    // Re-registering the exact chord already active is a no-op (the old
    // registration stays live; Windows would otherwise report the chord as
    // already registered under a second id).
    if state.registered && state.registered_match == Some(match_spec) {
        state.current = Some(trimmed.to_owned());
        return Ok(());
    }

    // Swap without a gap: register the new accelerator on a fresh random id
    // while the old registration remains active. On failure the old
    // registration is completely untouched; on success the old id is
    // unregistered and the active id/match are swapped atomically.
    let active_id = state.hotkey_id.load(Ordering::Acquire);
    let new_id = fresh_hotkey_id(active_id);
    match register_parsed(state.hwnd, new_id, &parsed) {
        Ok(()) => {
            if state.registered && active_id != new_id {
                // SAFETY: window-scoped hotkey on this thread's own window.
                unsafe {
                    let _ = UnregisterHotKey(Some(state.hwnd), active_id);
                }
            }
            state.hotkey_id.store(new_id, Ordering::Release);
            state.registered = true;
            state.registered_match = Some(match_spec);
            state.current = Some(trimmed.to_owned());
            Ok(())
        }
        Err(e) => {
            // Keep the previous registration (if any) untouched.
            let suffix = match state.current.as_deref() {
                Some(prev) if state.registered => format!("; kept previous hotkey '{prev}'"),
                _ => String::new(),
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
            // Hotkeys are registered window-scoped on this hidden message-only
            // window (`RegisterHotKey(Some(hwnd), random_id, …)`), so a
            // legitimate WM_HOTKEY targets this window with wParam = the random
            // id and lParam = (virtual-key << 16) | modifier bits. Accept only
            // an exact match of all three against the live registration *and*
            // confirm the physical key state ([`physical_chord_held`]): a forged
            // post with a wrong id/vk/modifier combination is ignored, and so
            // is a post that guesses the id/vk/modifiers while the chord is not
            // physically held (the message-only host can be located by a
            // same-integrity process enumerating `HWND_MESSAGE`, so without the
            // physical check the 16-bit id could be brute-forced). Thread-queue
            // WM_HOTKEY messages (hwnd == NULL, forged via PostThreadMessage)
            // never reach this proc and are ignored in the message loop.
            let id = wparam.0 as i32;
            let vk = ((lparam.0 >> 16) & 0xFFFF) as u32;
            let low_word_mods = (lparam.0 as u32) & 0xFFFF;
            let accepted = HOTKEY_STATE.with(|cell| {
                let guard = cell.borrow();
                let Some(state) = guard.as_ref() else {
                    return false;
                };
                if !state.matches(id, vk, low_word_mods) {
                    return false;
                }
                let Some(required) = state.registered_match else {
                    return false;
                };
                #[cfg(test)]
                if HOTKEY_TEST_BYPASS_PHYSICAL.load(std::sync::atomic::Ordering::SeqCst) {
                    // Test seam: the forged/window-message tests post WM_HOTKEY
                    // without synthesizing real keyboard input.
                    let _ = state.events.send(());
                    return true;
                }
                let (ctrl, alt, shift, win) = crate::current_modifier_state();
                // SAFETY: GetAsyncKeyState has no preconditions; the high bit is
                // set while the virtual key is physically down.
                let key_down =
                    (unsafe { GetAsyncKeyState(required.vk as i32) } as u16 & 0x8000) != 0;
                let recent_input = recent_physical_input();
                if !physical_chord_held(
                    required.mods,
                    ctrl,
                    alt,
                    shift,
                    win,
                    key_down,
                    recent_input,
                ) {
                    return false;
                }
                // If the receiver was dropped, keep the registration but drop
                // the event silently.
                let _ = state.events.send(());
                true
            });
            if accepted {
                crate::signal_main_wake();
            }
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
            // Hold `HOTKEY_REQUEST` across the state change: a caller whose
            // SendMessageTimeout expired cancels/removes the pending request
            // under the same lock, so it can never observe a late result and
            // the wndproc can never apply a change after failure was reported.
            let mut slot = lock(&HOTKEY_REQUEST);
            let Some(pending) = slot.as_mut() else {
                return LRESULT(0);
            };
            if pending.cookie != cookie || pending.cancelled {
                // Unknown/stale cookie or a request cancelled by the caller
                // after a timeout: ignore without touching any pointer/state.
                return LRESULT(0);
            }
            let accelerator = pending.accelerator.clone();
            let outcome = HOTKEY_STATE.with(|cell| {
                let mut guard = cell.borrow_mut();
                match guard.as_mut() {
                    Some(state) => register_on_thread(state, &accelerator),
                    None => Err("hotkey thread is not ready".to_owned()),
                }
            });
            pending.result = Some(outcome);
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
    hotkey_id: Arc<AtomicI32>,
    thread_id_slot: Arc<AtomicU32>,
) {
    // SAFETY: GetCurrentThreadId has no preconditions.
    let thread_id = unsafe { GetCurrentThreadId() };
    // Published before any window work so a ready-timeout detach can wake a
    // thread that already entered its message loop (see `spawn_hotkey`).
    thread_id_slot.store(thread_id, Ordering::Release);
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
        // Random per-launch title too: `FindWindowW(NULL, title)` also locates
        // message-only windows on current Windows, so no fixed window name may
        // identify the host.
        let title_w = wide(&format!(
            "SmoothScrollHotkeyHost-{:08x}{:08x}",
            random_icon_id(),
            random_icon_id()
        ));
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

        HOTKEY_STATE.with(|cell| {
            *cell.borrow_mut() = Some(HotkeyState {
                hwnd,
                events,
                hotkey_id,
                registered: false,
                registered_match: None,
                current: None,
            });
        });

        #[cfg(test)]
        {
            let slow_ms = FORCE_SLOW_READY_MS.load(Ordering::SeqCst);
            if slow_ms > 0 {
                // Simulate a slow/wedged pre-ready phase (window creation) so the
                // ready timeout in `spawn_hotkey` can be exercised.
                thread::sleep(Duration::from_millis(slow_ms));
            }
        }

        if ready_tx.send(Ok((thread_id, hwnd.0 as isize))).is_err() {
            let state = HOTKEY_STATE.with(|cell| cell.borrow_mut().take());
            if let Some(state) = state {
                let _ = UnregisterHotKey(Some(state.hwnd), state.hotkey_id.load(Ordering::Acquire));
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
                // Thread-queued messages: the benign stop wake-up, or forged
                // messages (`PostThreadMessage` with WM_HOTKEY / WM_QUIT /
                // WM_CLOSE / …). A legitimate hotkey is window-targeted
                // (`RegisterHotKey(Some(hwnd), …)`), so a thread-queue
                // WM_HOTKEY — even with the correct id/vk/modifiers — is a
                // forgery and is never accepted here.
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let state = HOTKEY_STATE.with(|cell| cell.borrow_mut().take());
        if let Some(state) = state {
            // Window-scoped unregistration runs on the hotkey thread.
            let _ = UnregisterHotKey(Some(state.hwnd), state.hotkey_id.load(Ordering::Acquire));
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
        hotkey_id: Arc::new(AtomicI32::new(0)),
        stop_event: Arc::new(StopEvent::unavailable()),
        join: None,
    }
}

/// Start the global hotkey thread. `spawn_hotkey` never fails; if the thread or
/// its hidden control window could not be created (or was not reported within
/// [`HOTKEY_READY_TIMEOUT`]), an unavailable service is returned and
/// `HotkeyService::set` returns an error; no hotkey is registered.
pub fn spawn_hotkey() -> (HotkeyService, Receiver<()>) {
    let (events_tx, events_rx) = mpsc::channel::<()>();
    let (ready_tx, ready_rx) = mpsc::channel::<Result<(u32, isize), String>>();
    let stop_event = match StopEvent::new() {
        Ok(event) => Arc::new(event),
        Err(_) => return (unavailable_hotkey(), events_rx),
    };
    let thread_stop = Arc::clone(&stop_event);
    let hotkey_id = Arc::new(AtomicI32::new(random_hotkey_id()));
    let thread_hotkey_id = Arc::clone(&hotkey_id);
    // Thread id published by the hotkey thread before its window work; lets a
    // ready-timeout detach wake a thread that already entered `GetMessageW`.
    let thread_id_slot = Arc::new(AtomicU32::new(0));
    let thread_id_slot_thread = Arc::clone(&thread_id_slot);
    match thread::Builder::new()
        .name("smoothscroll-hotkey".to_owned())
        .spawn(move || {
            run_hotkey_thread(
                events_tx,
                ready_tx,
                thread_stop,
                thread_hotkey_id,
                thread_id_slot_thread,
            );
        }) {
        Ok(join) => match ready_rx.recv_timeout(HOTKEY_READY_TIMEOUT) {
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
            Ok(Err(_)) | Err(mpsc::RecvTimeoutError::Disconnected) => {
                // The thread reported an error or exited before reporting:
                // it cleans up its own window on every pre-ready error path.
                let _ = join.join();
                (unavailable_hotkey(), events_rx)
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                // Detach: never join a thread that may be stuck in window
                // creation. The stop event is already signaled so the loop
                // exits immediately if it gets that far; if it reaches its
                // ready send, the dropped receiver makes the send fail and the
                // existing receiver-gone path unregisters/destroys the window.
                stop_event.signal();
                let tid = thread_id_slot.load(Ordering::Acquire);
                if tid != 0 {
                    // The thread may have sent ready in the microsecond window
                    // before the receiver was dropped and already be blocked in
                    // `GetMessageW`: a benign thread-queue wake-up makes it
                    // re-check the stop event and clean up.
                    let _ = unsafe { PostThreadMessageW(tid, WM_NULL, WPARAM(0), LPARAM(0)) };
                }
                drop(ready_rx);
                drop(join);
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
            cancelled: false,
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
    let result = {
        let mut outcome: Option<Result<(), String>> = None;
        let mut matched = false;
        if let Some(pending) = slot.as_mut() {
            if pending.cookie == cookie {
                matched = true;
                outcome = pending.result.take();
                if outcome.is_none() {
                    // Timed out / not processed: cancel under the request lock
                    // so the wndproc skips it if the message surfaces later.
                    pending.cancelled = true;
                }
            }
        }
        if matched {
            *slot = None;
        }
        outcome
    };
    result.unwrap_or_else(|| Err("hotkey request timed out or was not processed".to_owned()))
}

/// Signal the hotkey thread's stop event, wake its message loop and join it.
/// The thread unregisters any active hotkey and destroys its hidden control
/// window before exiting. Idempotent; never relies on `WM_QUIT`. The join is
/// bounded ([`HOTKEY_STOP_TIMEOUT`]): a wedged thread is detached.
pub(crate) fn stop_hotkey(service: &mut HotkeyService) {
    if let Some(join) = service.join.take() {
        service.stop_event.signal();
        if service.thread_id != 0 {
            // SAFETY: benign thread-queue wake-up so a blocked GetMessageW
            // returns; the loop's only stop condition is the stop event.
            // Failure means the thread already exited.
            let _ = unsafe { PostThreadMessageW(service.thread_id, WM_NULL, WPARAM(0), LPARAM(0)) };
        }
        let deadline = Instant::now() + HOTKEY_STOP_TIMEOUT;
        while !join.is_finished() && Instant::now() < deadline {
            thread::sleep(HOTKEY_STOP_POLL);
        }
        if join.is_finished() {
            let _ = join.join();
        }
        // Otherwise the join handle is dropped (detached): the stop event is
        // already signaled, so the thread cleans up as soon as it wakes.
        service.thread_id = 0;
        service.hwnd = 0;
        service.hotkey_id.store(0, Ordering::Release);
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
    use windows::core::BOOL;
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, FindWindowW, GetClassNameW, GetWindowThreadProcessId, IsWindow, PostMessageW,
    };

    /// Serializes the tests that spawn hotkey hosts while the process-global
    /// `FORCE_SLOW_READY_MS` seam is set: any concurrent `spawn_hotkey` would
    /// otherwise time out too and see an unavailable service. Follows the tray
    /// slow-ready test seam pattern.
    static SPAWN_TEST_LOCK: Mutex<()> = Mutex::new(());

    /// `WM_HOTKEY` `lParam`: low word = modifier bits, high word = virtual key.
    fn window_hotkey_lparam(vk: u32, low_word_mods: u32) -> LPARAM {
        LPARAM(((((vk & 0xFFFF) << 16) | (low_word_mods & 0xFFFF)) as usize) as isize)
    }

    /// Post a window-targeted `WM_HOTKEY` to the hidden hotkey control window.
    fn post_window_hotkey(hwnd: HWND, id: i32, vk: u32, low_word_mods: u32) {
        // SAFETY: plain PostMessageW to the test's own hotkey host window.
        let _ = unsafe {
            PostMessageW(
                Some(hwnd),
                WM_HOTKEY,
                WPARAM(id as usize),
                window_hotkey_lparam(vk, low_word_mods),
            )
        };
    }

    /// Window class name of the hidden hotkey host (for the random/hidden class
    /// assertions).
    fn class_of(hwnd: HWND) -> String {
        let mut buf = [0u16; 256];
        // SAFETY: valid test-owned HWND and a matching stack buffer.
        let n = unsafe { GetClassNameW(hwnd, &mut buf) }.max(0) as usize;
        crate::util::from_wide(&buf[..n.min(buf.len())])
    }

    /// `EnumWindows` callback: records whether `target` appears among top-level
    /// windows. Message-only hosts must never be enumerated here.
    unsafe extern "system" fn find_top_level_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        // SAFETY: `lparam` is the `&mut (HWND, bool)` from `is_top_level_window`.
        let state = &mut *(lparam.0 as *mut (HWND, bool));
        if state.0 .0 == hwnd.0 {
            state.1 = true;
            return BOOL(0);
        }
        BOOL(1)
    }

    fn is_top_level_window(hwnd: HWND) -> bool {
        let mut state = (hwnd, false);
        // SAFETY: callback writes only into `state`, which outlives the call.
        let _ = unsafe {
            EnumWindows(
                Some(find_top_level_proc),
                LPARAM(&mut state as *mut (HWND, bool) as isize),
            )
        };
        state.1
    }

    #[test]
    fn random_hotkey_ids_are_in_range_and_vary() {
        let ids: std::collections::HashSet<i32> = (0..64).map(|_| random_hotkey_id()).collect();
        assert!(ids.iter().all(|id| (1..=0xBFFF).contains(id)));
        assert!(ids.len() > 1, "per-launch ids must vary");
    }

    #[test]
    fn fresh_hotkey_id_fallback_stays_in_application_range() {
        assert_eq!(fallback_hotkey_id(0xBFFF), 1, "must not wrap to 0xC000");
        assert_eq!(fallback_hotkey_id(0xBFFE), 0xBFFF);
        assert_eq!(fallback_hotkey_id(1), 2);
        assert_eq!(fallback_hotkey_id(0), 1);
        assert_eq!(fallback_hotkey_id(-5), 1);
        for avoid in [0, 1, 2, 0xBFFD, 0xBFFE, 0xBFFF, 0xC000, -1] {
            let id = fallback_hotkey_id(avoid);
            assert!(
                (1..=0xBFFF).contains(&id),
                "fallback id {id:#x} out of range for avoid {avoid:#x}"
            );
            assert_ne!(id, avoid, "fallback must differ from avoid {avoid:#x}");
        }
        for _ in 0..64 {
            let id = fresh_hotkey_id(0xBFFF);
            assert!((1..=0xBFFF).contains(&id), "fresh id {id:#x} out of range");
            assert_ne!(id, 0xBFFF);
        }
    }

    #[test]
    fn unavailable_hotkey_reports_not_available_and_set_fails() {
        let service = unavailable_hotkey();
        assert!(
            !service.is_available(),
            "a hotkey service whose thread failed to start must report unavailable"
        );
        assert!(
            !service.is_running(),
            "an unavailable hotkey service must not report a running thread"
        );
        assert!(service.set("Ctrl+Alt+S").is_err());
        assert!(service.set("").is_err());
        service.stop();
    }

    /// PS-10: a wedged pre-ready host must not block runtime startup forever.
    /// `spawn_hotkey` waits at most `HOTKEY_READY_TIMEOUT`, returns an
    /// unavailable service, and the detached thread cleans itself up when its
    /// late ready send finds the receiver gone / the stop event set.
    #[test]
    fn spawn_hotkey_ready_timeout_is_bounded_and_returns_unavailable() {
        // The slow-ready seam is process-global: keep other hotkey-spawning
        // tests out while it is armed.
        let _spawn_lock = SPAWN_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        struct ResetSlowReady;
        impl Drop for ResetSlowReady {
            fn drop(&mut self) {
                FORCE_SLOW_READY_MS.store(0, Ordering::SeqCst);
            }
        }
        let _reset = ResetSlowReady;
        FORCE_SLOW_READY_MS.store(2300, Ordering::SeqCst);
        let t0 = Instant::now();
        let (service, _rx) = spawn_hotkey();
        let elapsed = t0.elapsed();
        assert!(
            !service.is_available(),
            "a ready timeout must return the unavailable service"
        );
        assert!(
            service.set("Ctrl+Alt+S").is_err(),
            "an unavailable service must reject set()"
        );
        assert!(
            elapsed >= Duration::from_millis(1300) && elapsed < Duration::from_millis(2700),
            "ready wait must be bounded near {HOTKEY_READY_TIMEOUT:?}, took {elapsed:?}"
        );
        // Let the detached thread wake from its simulated slow pre-ready phase
        // (2.3 s after spawn): it must see the failed ready send / stop event,
        // unregister (nothing registered) and destroy its window without
        // panicking; the process stays healthy and a fresh service starts.
        thread::sleep(Duration::from_millis(1200));
        FORCE_SLOW_READY_MS.store(0, Ordering::SeqCst);
        let (fresh, _rx2) = spawn_hotkey();
        assert!(
            fresh.is_available(),
            "a fresh hotkey host must start after a timed-out one cleaned up"
        );
        fresh.stop();
        service.stop();
    }

    #[test]
    fn physical_chord_held_requires_registered_modifiers_or_bare_key() {
        // Ctrl+Alt chord: both required modifiers down; extras allowed; the
        // trigger key may already be released.
        let ctrl_alt = MOD_CONTROL.0 | MOD_ALT.0;
        assert!(physical_chord_held(
            ctrl_alt, true, true, false, false, false, false
        ));
        assert!(physical_chord_held(
            ctrl_alt, true, true, true, true, false, false
        ));
        assert!(!physical_chord_held(
            ctrl_alt, true, false, false, false, true, false
        ));
        assert!(!physical_chord_held(
            ctrl_alt, false, true, false, false, true, false
        ));
        assert!(!physical_chord_held(
            ctrl_alt, false, false, false, false, true, false
        ));

        // Ctrl+Alt+Shift+Win: every registered modifier is required.
        let all = MOD_CONTROL.0 | MOD_ALT.0 | MOD_SHIFT.0 | MOD_WIN.0;
        assert!(physical_chord_held(
            all, true, true, true, true, false, false
        ));
        assert!(!physical_chord_held(
            all, true, true, true, false, true, false
        ));
        assert!(!physical_chord_held(
            all, true, true, false, true, true, false
        ));
        assert!(!physical_chord_held(
            all, true, false, true, true, true, false
        ));
        assert!(!physical_chord_held(
            all, false, true, true, true, true, false
        ));

        // Bare F-key chord (no modifiers): the virtual key itself must be down.
        assert!(physical_chord_held(
            0, false, false, false, false, true, false
        ));
        assert!(!physical_chord_held(
            0, false, false, false, false, false, false
        ));
        // Extra modifiers down do not substitute for the key itself.
        assert!(!physical_chord_held(
            0, true, true, true, true, false, false
        ));

        // MOD_NOREPEAT / unknown bits are masked out: Ctrl-only + NOREPEAT
        // requires just Ctrl.
        let ctrl_norepeat = MOD_CONTROL.0 | MOD_NOREPEAT.0;
        assert!(physical_chord_held(
            ctrl_norepeat,
            true,
            false,
            false,
            false,
            false,
            false
        ));
        assert!(!physical_chord_held(
            ctrl_norepeat,
            false,
            true,
            true,
            true,
            true,
            false
        ));

        // Recent physical input (Sticky Keys/OSK/fast taps) is an additional
        // acceptance path even when no chord key is down at handling time.
        assert!(physical_chord_held(
            ctrl_alt, false, false, false, false, false, true
        ));
        assert!(physical_chord_held(
            0, false, false, false, false, false, true
        ));
        // Recent-input predicate window boundaries (wrapping-safe).
        assert!(input_recent(1_000, 1_000, RECENT_INPUT_WINDOW_MS));
        assert!(input_recent(
            1_000,
            1_000 + RECENT_INPUT_WINDOW_MS,
            RECENT_INPUT_WINDOW_MS
        ));
        assert!(!input_recent(
            1_000,
            1_000 + RECENT_INPUT_WINDOW_MS + 1,
            RECENT_INPUT_WINDOW_MS
        ));
        assert!(input_recent(u32::MAX - 10, 5, 100));
        assert!(!input_recent(u32::MAX - 300, 5, RECENT_INPUT_WINDOW_MS));

        // `chord_modifiers` returns registration modifiers (with MOD_NOREPEAT)
        // and match bits without it.
        let parsed = parse_hotkey("Ctrl+Alt+Shift+F12").expect("test chord parses");
        let (reg_mods, match_mods) = chord_modifiers(&parsed);
        assert_ne!(reg_mods.0 & MOD_NOREPEAT.0, 0);
        assert_eq!(match_mods & MOD_NOREPEAT.0, 0);
        assert_eq!(match_mods, MOD_CONTROL.0 | MOD_ALT.0 | MOD_SHIFT.0);
    }

    /// A failed swap (the new accelerator is already registered by another
    /// service) must leave the previous registration and its active id
    /// untouched, and the old accelerator must still fire.
    #[test]
    fn failed_hotkey_swap_keeps_previous_registration_active() {
        let _spawn_lock = SPAWN_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (service, rx) = spawn_hotkey();
        let (other, _other_rx) = spawn_hotkey();
        assert!(service.is_available(), "primary hotkey host must start");
        assert!(other.is_available(), "secondary hotkey host must start");
        let candidates = [
            "Ctrl+Alt+Shift+F6",
            "Ctrl+Alt+Shift+F5",
            "Ctrl+Alt+Shift+F4",
            "Ctrl+Alt+Shift+F3",
            "Ctrl+Alt+Shift+F2",
            "Ctrl+Alt+Shift+F1",
        ];
        let mut first = None;
        for candidate in candidates {
            if service.set(candidate).is_ok() {
                first = Some(candidate);
                break;
            }
        }
        let first = first.expect("at least one candidate must register on the primary service");
        let mut second = None;
        for candidate in candidates {
            if candidate != first && other.set(candidate).is_ok() {
                second = Some(candidate);
                break;
            }
        }
        let second =
            second.expect("at least one other candidate must register on the second service");

        let old_id = service.hotkey_id.load(Ordering::Acquire);
        let old_parsed = parse_hotkey(first).expect("old accelerator parses");
        let old_vk = old_parsed.vk;
        let (_, old_mods) = chord_modifiers(&old_parsed);

        // The second service owns `second`, so the primary's swap must fail
        // without disturbing its old registration.
        assert!(
            service.set(second).is_err(),
            "swapping to an accelerator owned by another service must fail"
        );
        assert_eq!(
            service.hotkey_id.load(Ordering::Acquire),
            old_id,
            "failed swap must keep the previous active hotkey id"
        );

        struct BypassPhysical;
        impl Drop for BypassPhysical {
            fn drop(&mut self) {
                HOTKEY_TEST_BYPASS_PHYSICAL.store(false, Ordering::SeqCst);
            }
        }
        let _bypass = BypassPhysical;
        HOTKEY_TEST_BYPASS_PHYSICAL.store(true, Ordering::SeqCst);
        post_window_hotkey(HWND(service.hwnd as *mut c_void), old_id, old_vk, old_mods);
        rx.recv_timeout(Duration::from_secs(2))
            .unwrap_or_else(|e| panic!("previous hotkey must stay active after failed swap: {e}"));

        other.stop();
        service.stop();
    }

    #[test]
    fn window_scoped_hotkey_validates_id_vk_mods_and_ignores_thread_queue_and_forged_lifecycle() {
        // Hold the spawn lock so the slow-ready timeout test cannot make this
        // test's `spawn_hotkey` calls time out.
        let _spawn_lock = SPAWN_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (service, rx) = spawn_hotkey();
        assert!(
            service.is_available(),
            "hotkey host must report available after a successful spawn"
        );
        assert!(
            service.is_running(),
            "hotkey thread must report running after a successful spawn"
        );
        assert_ne!(service.hwnd, 0, "hotkey host must start");
        assert_ne!(service.thread_id, 0, "hotkey thread id must be reported");
        assert_ne!(
            service.hotkey_id.load(Ordering::Acquire),
            0,
            "hotkey id must be allocated"
        );
        let hwnd = HWND(service.hwnd as *mut c_void);
        let thread_id = service.thread_id;

        // The host window is message-only with a random per-launch class and
        // title: it is not enumerated by `EnumWindows`, has no fixed/predictable
        // class or title to `FindWindowW` for, and a second service must get a
        // different class.
        let class = class_of(hwnd);
        assert!(
            class.starts_with("SmoothScrollHotkeyHost_"),
            "unexpected hotkey host class: {class}"
        );
        let suffix = &class["SmoothScrollHotkeyHost_".len()..];
        assert_eq!(suffix.len(), 16, "class suffix must be two 32-bit hex ids");
        assert!(suffix.chars().all(|c| c.is_ascii_hexdigit()));
        assert!(
            !is_top_level_window(hwnd),
            "message-only hotkey host must not be enumerated by EnumWindows"
        );
        let legacy_class = wide("SmoothScrollHotkeyHost");
        let legacy_title = wide("SmoothScroll hotkey host");
        // SAFETY: plain FindWindowW queries for the legacy fixed names.
        assert!(
            unsafe { FindWindowW(PCWSTR(legacy_class.as_ptr()), PCWSTR::null()) }.is_err(),
            "hotkey host must not be findable by a fixed/legacy class name"
        );
        // Another (pre-fix) SmoothScroll process on the machine may still own a
        // hotkey host with the legacy fixed title; what matters is that *this*
        // process' host is not found by it.
        // SAFETY: plain FindWindowW/GetWindowThreadProcessId queries.
        if let Ok(found) = unsafe { FindWindowW(PCWSTR::null(), PCWSTR(legacy_title.as_ptr())) } {
            if !found.0.is_null() {
                let mut pid = 0u32;
                let _ = unsafe { GetWindowThreadProcessId(found, Some(&mut pid)) };
                assert_ne!(
                    pid,
                    std::process::id(),
                    "this process' hotkey host must not be findable by the fixed legacy title"
                );
            }
        }
        let (other_class_probe, _other_probe_rx) = spawn_hotkey();
        assert!(other_class_probe.is_available());
        let other_class = class_of(HWND(other_class_probe.hwnd as *mut c_void));
        assert_ne!(
            class, other_class,
            "per-launch hotkey host classes must differ"
        );
        other_class_probe.stop();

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
        for candidate in candidates {
            match service.set(candidate) {
                Ok(()) => {
                    accel = Some(candidate);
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
        // A successful registration swap may allocate a fresh random id, so
        // read the active id after `set` returns.
        let hotkey_id = service.hotkey_id.load(Ordering::Acquire);
        assert_ne!(hotkey_id, 0, "active hotkey id must be allocated after set");
        let parsed = parse_hotkey(accel).expect("test accelerator parses");
        let vk = parsed.vk;
        let (_, match_mods) = chord_modifiers(&parsed);
        assert_ne!(match_mods, 0, "test accelerator has modifiers");

        // Invalid accelerator is rejected without dropping the live
        // registration; a second service still gets the "already in use" error
        // for the same accelerator under window-scoped registration.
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

        // --- physical key-state confirmation: a posted window WM_HOTKEY with
        // the exact id/vk/modifier bits is rejected while the chord is not
        // physically held (no synthetic input in platform tests). This closes
        // the "find the HWND + brute-force the 16-bit id" residual. ------------
        post_window_hotkey(hwnd, hotkey_id, vk, match_mods);
        assert!(
            rx.recv_timeout(Duration::from_millis(200)).is_err(),
            "WM_HOTKEY with exact id/vk/mods must be rejected while the chord is not physically held"
        );

        // Test seam: bypass the physical key-state check so the remaining
        // window-message delivery tests can post WM_HOTKEY without real input.
        // (The real-input path is verified separately: probe's SendInput trigger
        // holds the modifiers down while the keys are pressed.)
        struct BypassPhysical;
        impl Drop for BypassPhysical {
            fn drop(&mut self) {
                HOTKEY_TEST_BYPASS_PHYSICAL.store(false, std::sync::atomic::Ordering::SeqCst);
            }
        }
        let _bypass = BypassPhysical;
        HOTKEY_TEST_BYPASS_PHYSICAL.store(true, std::sync::atomic::Ordering::SeqCst);

        // --- legitimate delivery: window-targeted WM_HOTKEY with exact
        // id + vk + modifier bits fires ----------------------------------------
        post_window_hotkey(hwnd, hotkey_id, vk, match_mods);
        rx.recv_timeout(Duration::from_secs(2))
            .unwrap_or_else(|e| panic!("window WM_HOTKEY for {accel} must fire: {e}"));

        // Windows may echo MOD_NOREPEAT in the low word; masked-out validation
        // must still accept the legitimate message.
        post_window_hotkey(hwnd, hotkey_id, vk, match_mods | MOD_NOREPEAT.0);
        rx.recv_timeout(Duration::from_secs(2))
            .unwrap_or_else(|e| panic!("WM_HOTKEY with echoed MOD_NOREPEAT must fire: {e}"));

        // --- wrong id / wrong vk / wrong or extra modifier bits are ignored ---
        let wrong_id = if hotkey_id == 1 { 2 } else { hotkey_id - 1 };
        post_window_hotkey(hwnd, wrong_id, vk, match_mods);
        assert!(
            rx.recv_timeout(Duration::from_millis(150)).is_err(),
            "WM_HOTKEY with a wrong id must be ignored"
        );
        let wrong_vk = vk.wrapping_add(1);
        post_window_hotkey(hwnd, hotkey_id, wrong_vk, match_mods);
        assert!(
            rx.recv_timeout(Duration::from_millis(150)).is_err(),
            "WM_HOTKEY with a wrong virtual-key code must be ignored"
        );
        let missing_mod = match_mods ^ MOD_SHIFT.0;
        assert_ne!(missing_mod, match_mods);
        post_window_hotkey(hwnd, hotkey_id, vk, missing_mod);
        assert!(
            rx.recv_timeout(Duration::from_millis(150)).is_err(),
            "WM_HOTKEY with a wrong modifier low word must be ignored"
        );
        post_window_hotkey(hwnd, hotkey_id, vk, match_mods | MOD_WIN.0);
        assert!(
            rx.recv_timeout(Duration::from_millis(150)).is_err(),
            "WM_HOTKEY with extra modifier bits must be ignored"
        );

        // --- thread-queue WM_HOTKEY is a forgery even with the exact
        // id + vk + modifiers (hotkeys are window-scoped, not thread-scoped) --
        // SAFETY: plain PostThreadMessageW to the test's own hotkey thread.
        let _ = unsafe {
            PostThreadMessageW(
                thread_id,
                WM_HOTKEY,
                WPARAM(hotkey_id as usize),
                window_hotkey_lparam(vk, match_mods),
            )
        };
        assert!(
            rx.recv_timeout(Duration::from_millis(150)).is_err(),
            "thread-queue WM_HOTKEY (even with the exact id/vk/mods) must be ignored"
        );
        let _ = unsafe {
            PostThreadMessageW(
                thread_id,
                WM_HOTKEY,
                WPARAM(wrong_id as usize),
                window_hotkey_lparam(wrong_vk, match_mods),
            )
        };
        assert!(
            rx.recv_timeout(Duration::from_millis(150)).is_err(),
            "thread-queue WM_HOTKEY with a wrong id/vk must be ignored"
        );

        // --- forged thread/window lifecycle messages (all below WM_USER and
        // hence not blocked by UIPI) must not stop or destroy the hotkey host --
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

        // The legitimate window-targeted path still fires after all forged
        // traffic.
        post_window_hotkey(hwnd, hotkey_id, vk, match_mods);
        rx.recv_timeout(Duration::from_secs(2))
            .unwrap_or_else(|e| panic!("window WM_HOTKEY after forged traffic must fire: {e}"));

        // Normal stop still works: unregisters, destroys the control window and
        // joins promptly. `is_running` reports the live/dead state.
        assert!(
            service.is_running(),
            "hotkey thread must report running before stop"
        );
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
        assert!(service2.is_available());
        service2
            .set(accel)
            .expect("accelerator must be free after stop unregistered it");
        service2.stop();
    }
}
