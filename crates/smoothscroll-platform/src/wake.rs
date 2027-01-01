//! Auto-reset wake events and the runtime's process-wide main wake handle.
//!
//! The runtime's main loop blocks on a [`WakeEvent`] instead of sleeping a
//! fixed interval. Tray and hotkey threads signal the main wake right after
//! enqueueing their channel events, so runtime wakeups are event-driven while
//! the existing channel still carries the actual payload.
//!
//! A [`WakeEvent`] is an auto-reset Win32 event (`CreateEventW` with
//! `bManualReset = false`, `bInitialState = false`):
//! * one `signal()` (set) satisfies exactly one `wait()` and resets the event;
//! * a `wait(timeout_ms)` that times out leaves it unsignaled and returns
//!   `false`;
//! * multiple signals before a wait collapse into one wakeup — callers must
//!   re-check their state (channel/deadline) after every wait, never assume
//!   one wake per event.
//!
//! Named events: [`WakeEvent::open_or_create`] uses `CreateEventW` with a
//! `Local\\...` name. Two handles opened with the same name in the same
//! session refer to the same kernel event, so the UI child and runtime (or
//! the tray thread and runtime) can share a wake path across processes.

use std::ffi::c_void;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, SetLastError, ERROR_ALREADY_EXISTS, ERROR_SUCCESS, HANDLE,
    WAIT_OBJECT_0,
};
use windows::Win32::System::Threading::{CreateEventW, ResetEvent, SetEvent, WaitForSingleObject};

use crate::util::{lock, wide};

/// Inner kernel handle; `Arc`-shared by clones and closed on the last drop.
struct WakeEventInner {
    /// Raw `HANDLE` stored as `isize` so `WakeEvent` is `Send + Sync` without
    /// relying on `windows` handle auto-traits.
    handle: isize,
    /// Immediate-wake spin guard shared by all clones of this event. Normally
    /// uncontended (one waiter); a mutex is enough and keeps the state simple.
    spin: Mutex<SpinState>,
}

impl Drop for WakeEventInner {
    fn drop(&mut self) {
        // SAFETY: `handle` came from a successful `CreateEventW` and is closed
        // exactly once, when the last clone is dropped.
        unsafe {
            let _ = CloseHandle(HANDLE(self.handle as *mut c_void));
        }
    }
}

/// Spin-guard state for one wake event.
///
/// A pre-created manual-reset event with the same name (F-03 root cause) stays
/// signaled forever, so `WaitForSingleObject` returns immediately on every
/// call and a main loop that waits on it would spin at 100 %. [`WakeEvent::wait`]
/// counts consecutive near-instant signaled waits and inserts an exponential
/// backoff sleep once a burst is detected; any timed-out wait or a wait that
/// took at least [`INSTANT_WAKE_THRESHOLD`] resets the guard.
#[derive(Debug, Default)]
struct SpinState {
    /// Consecutive signaled waits that returned within [`INSTANT_WAKE_THRESHOLD`].
    instant_wakes: u32,
    /// Backoff exponent: sleep `1 << backoff_shift` ms on the next detected burst.
    backoff_shift: u32,
}

/// A signaled wait completing faster than this is considered "immediate".
/// Legitimate wakeups can occasionally be this fast when a signal arrived just
/// before `wait`; only repeated consecutive immediate wakes trigger backoff.
const INSTANT_WAKE_THRESHOLD: Duration = Duration::from_millis(1);
/// Consecutive immediate wakes tolerated before a backoff sleep is inserted.
const SPIN_WAKES_BEFORE_BACKOFF: u32 = 8;
/// First backoff sleep after a detected burst, doubled per subsequent burst.
const SPIN_BACKOFF_BASE_MS: u64 = 1;
/// Cap on the backoff exponent: 1 << 6 = 64 ms max sleep per burst.
const SPIN_BACKOFF_MAX_SHIFT: u32 = 6;

/// Advance the immediate-wake spin guard after one `WaitForSingleObject` result.
///
/// Returns `Some(delay)` when the caller must sleep (a burst of near-instant
/// signaled waits on a non-zero timeout was detected), `None` otherwise.
/// Explicit non-blocking polls (`timeout_ms == 0`) are caller-driven and do not
/// touch the guard; a timed-out/failed wait or a wait that took at least
/// [`INSTANT_WAKE_THRESHOLD`] resets both the burst count and the backoff.
fn spin_guard_after_wait(
    state: &mut SpinState,
    signaled: bool,
    elapsed: Duration,
    timeout_ms: u32,
) -> Option<Duration> {
    if timeout_ms == 0 {
        return None;
    }
    if !signaled || elapsed >= INSTANT_WAKE_THRESHOLD {
        state.instant_wakes = 0;
        state.backoff_shift = 0;
        return None;
    }
    state.instant_wakes = state.instant_wakes.saturating_add(1);
    if state.instant_wakes < SPIN_WAKES_BEFORE_BACKOFF {
        return None;
    }
    state.instant_wakes = 0;
    let shift = state.backoff_shift.min(SPIN_BACKOFF_MAX_SHIFT);
    state.backoff_shift = (state.backoff_shift + 1).min(SPIN_BACKOFF_MAX_SHIFT);
    Some(Duration::from_millis(SPIN_BACKOFF_BASE_MS << shift))
}

/// Cloneable handle to an auto-reset wake event.
///
/// Clones share one kernel event (and one close on the final drop). Dropping
/// the last clone closes the handle; pending waiters are not a concern because
/// `wait` borrows the handle for the duration of the call.
#[derive(Clone)]
pub struct WakeEvent {
    inner: Arc<WakeEventInner>,
}

impl WakeEvent {
    fn from_handle(handle: HANDLE) -> Option<Self> {
        if handle.0.is_null() {
            return None;
        }
        Some(Self {
            inner: Arc::new(WakeEventInner {
                handle: handle.0 as isize,
                spin: Mutex::new(SpinState::default()),
            }),
        })
    }

    fn raw(&self) -> HANDLE {
        HANDLE(self.inner.handle as *mut c_void)
    }

    /// Create an unnamed auto-reset event, initially unsignaled.
    pub fn new() -> Option<Self> {
        // SAFETY: no attributes, auto-reset, initially unsignaled, unnamed.
        let handle = unsafe { CreateEventW(None, false, false, PCWSTR::null()) }.ok()?;
        Self::from_handle(handle)
    }

    /// Open an existing auto-reset event, or create it when absent.
    ///
    /// `name` should be session-local (`Local\\...`) so two processes in the
    /// same session share the event. Returns `None` on failure (invalid name,
    /// access denied, etc.).
    ///
    /// A pre-created named object is **not trusted** (F-03 root cause): a
    /// same-user process can create the name as a manual-reset event (or keep
    /// it permanently signaled); `CreateEventW` would silently open it while
    /// ignoring our auto-reset flag, and every wait would return immediately.
    /// When the object already existed (`ERROR_ALREADY_EXISTS`), the opened
    /// handle is probed for auto-reset behaviour and a hostile object is
    /// discarded in favour of a **private unnamed auto-reset event**:
    /// * in-process signalers (`set_main_wake`/`signal_main_wake`) keep working
    ///   because they signal this returned handle;
    /// * cross-process openers (UI child / second launch) open the pre-existing
    ///   name instead and therefore degrade to their polling fallbacks (300 ms
    ///   / 1 s file poll) — and a hostile `ui-wake` name also cannot spin the
    ///   UI child's wake waiter, since opening it there yields a private event
    ///   that nobody signals.
    ///
    /// A legitimate pre-existing auto-reset event is trusted and a pending
    /// signal on it is preserved across the probe.
    pub fn open_or_create(name: &str) -> Option<Self> {
        match open_wake(name) {
            WakeOpen::Shared(event) | WakeOpen::PrivateFallback(event) => Some(event),
            WakeOpen::Unavailable => None,
        }
    }

    /// Signal the event (`SetEvent`; wakes one waiter). Best-effort and
    /// non-blocking; never panics.
    pub fn signal(&self) {
        // SAFETY: `raw()` is a live event handle owned by `self`.
        unsafe {
            let _ = SetEvent(self.raw());
        }
    }

    /// Wait up to `timeout_ms` for the event to be signaled.
    ///
    /// Returns `true` when signaled (the auto-reset clears it), `false` on
    /// timeout (or if the wait fails, e.g. an invalid handle). `timeout_ms = 0`
    /// polls without blocking; `u32::MAX` waits indefinitely.
    ///
    /// Immediate-wake spin defense: a wait with a non-zero timeout that is
    /// signaled again and again within [`INSTANT_WAKE_THRESHOLD`] (e.g. a
    /// pre-created manual-reset event that stays signaled) is backed off with
    /// an exponential 1→2→4→…→64 ms sleep after each burst of
    /// [`SPIN_WAKES_BEFORE_BACKOFF`] immediate wakes, so the event can no
    /// longer spin a caller's main loop at 100 % CPU. Normal wakeups (or any
    /// timeout) reset the guard.
    pub fn wait(&self, timeout_ms: u32) -> bool {
        if timeout_ms == 0 {
            // Explicit non-blocking poll: caller manages its own cadence.
            // SAFETY: `raw()` is a live event handle owned by `self`.
            return unsafe { WaitForSingleObject(self.raw(), 0) == WAIT_OBJECT_0 };
        }
        let started = Instant::now();
        // SAFETY: `raw()` is a live event handle owned by `self`.
        let result = unsafe { WaitForSingleObject(self.raw(), timeout_ms) };
        let signaled = result == WAIT_OBJECT_0;
        let elapsed = started.elapsed();
        let delay = {
            let mut state = lock(&self.inner.spin);
            spin_guard_after_wait(&mut state, signaled, elapsed, timeout_ms)
        };
        if let Some(delay) = delay {
            std::thread::sleep(delay);
        }
        signaled
    }
}

/// Result of opening (or creating) a named wake event, distinguishing a shared
/// pre-existing auto-reset event from the private fallback returned when a
/// same-user process pre-created a hostile (manual-reset / pinned-signaled)
/// named object. Callers should log a fallback or unavailable wake path.
pub enum WakeOpen {
    /// The named event is shared (created now or opened existing auto-reset).
    Shared(WakeEvent),
    /// A pre-existing hostile named object was rejected; this private unnamed
    /// auto-reset event only carries in-process signals.
    PrivateFallback(WakeEvent),
    /// The event could not be created at all.
    Unavailable,
}

/// Open an existing auto-reset event, or create it when absent, reporting
/// whether the returned event is shared, a private fallback, or unavailable.
///
/// `name` should be session-local (`Local\\...`). A pre-created named object is
/// **not trusted** (F-03 root cause): when `CreateEventW` reports
/// `ERROR_ALREADY_EXISTS` the handle is probed for auto-reset behaviour, and a
/// hostile manual-reset / permanently-signaled object is closed and replaced
/// with a private unnamed auto-reset event ([`WakeOpen::PrivateFallback`]).
/// In-process signalers keep working on the fallback; cross-process openers
/// open the pre-existing name and degrade to their polling fallbacks.
pub fn open_wake(name: &str) -> WakeOpen {
    let wname = wide(name);
    // Clear this thread's last error so `ERROR_ALREADY_EXISTS` below is
    // attributable to this call.
    // SAFETY: SetLastError has no preconditions.
    unsafe { SetLastError(ERROR_SUCCESS) };
    // SAFETY: `wname` is NUL-terminated and outlives the call; auto-reset,
    // initially unsignaled.
    let handle = match unsafe { CreateEventW(None, false, false, PCWSTR(wname.as_ptr())) } {
        Ok(handle) if !handle.0.is_null() => handle,
        _ => return WakeOpen::Unavailable,
    };
    // SAFETY: GetLastError immediately after the successful call.
    let existed = unsafe { GetLastError() } == ERROR_ALREADY_EXISTS;
    if existed && unsafe { opened_event_behaves_manual_reset(handle) } {
        // F-03: the name was pre-created as a manual-reset / pinned-signaled
        // object. Drop our handle to it and use a private auto-reset event so
        // the waiter cannot spin and in-process signals still work.
        // SAFETY: `handle` is owned by this call and not used afterwards.
        let _ = unsafe { CloseHandle(handle) };
        return match WakeEvent::new() {
            Some(event) => WakeOpen::PrivateFallback(event),
            None => WakeOpen::Unavailable,
        };
    }
    match WakeEvent::from_handle(handle) {
        Some(event) => WakeOpen::Shared(event),
        None => {
            // SAFETY: `handle` is non-null and not wrapped anywhere.
            let _ = unsafe { CloseHandle(handle) };
            WakeOpen::Unavailable
        }
    }
}

/// Behavioural probe for a named event handle that already existed when we
/// opened it: `true` when the object behaves like a manual-reset (or externally
/// kept-signaled) event rather than a plain auto-reset event.
///
/// A genuine auto-reset event is left as it was found: a pending signal is
/// consumed by the first probe wait and restored with `SetEvent`, while an
/// unsignaled event is left unsignaled (the probe's own `SetEvent` is consumed
/// by the two zero-timeout waits).
///
/// A manual-reset object that was **unsignaled** as found is reset back to
/// unsignaled with `ResetEvent` after detection, so our probe does not leave an
/// unowned, pre-existing object signaled (which could alter other waiters).
/// A manual-reset object that was already signaled is left signaled (restoring
/// the state it had before the probe; waits on a manual-reset event do not
/// consume its signal). Races with a concurrent legitimate signaler can only
/// cause a false "untrusted" verdict (wake delivery degrades to polling, which
/// is safe); a manual-reset object can never pass.
///
/// # Safety
/// `handle` must be a live event handle.
unsafe fn opened_event_behaves_manual_reset(handle: HANDLE) -> bool {
    // SAFETY: caller guarantees a live event handle; zero-timeout polls only.
    unsafe {
        let first = WaitForSingleObject(handle, 0);
        if first == WAIT_OBJECT_0 {
            // Auto-reset: this wait consumed the pending signal, so the second
            // poll must time out. Manual-reset (or a concurrent re-signal):
            // still signaled -> untrusted.
            if WaitForSingleObject(handle, 0) == WAIT_OBJECT_0 {
                // Already signaled before the probe and manual-reset stays
                // signaled: leave it in its original signaled state.
                return true;
            }
            // Restore the pending signal consumed above so a startup signal is
            // not lost.
            let _ = SetEvent(handle);
            return false;
        }
        // Unsignaled: set it and check whether it stays set across two waits.
        // An auto-reset event is consumed by the first wait, so the second one
        // times out; a manual-reset event stays signaled.
        let _ = SetEvent(handle);
        let first = WaitForSingleObject(handle, 0) == WAIT_OBJECT_0;
        let second = WaitForSingleObject(handle, 0) == WAIT_OBJECT_0;
        if first && second {
            // Restore the pre-existing object's unsignaled state so the probe
            // does not leave an unowned manual-reset event signaled.
            let _ = ResetEvent(handle);
            return true;
        }
        // Auto-reset: the probe signal was consumed (or raced with a real
        // signaler), leaving the object unsignaled as found.
        false
    }
}

/// Process-wide main-runtime wake event, installed by the runtime with
/// [`set_main_wake`] and signaled by tray/hotkey threads through
/// [`signal_main_wake`].
fn main_wake_slot() -> &'static Mutex<Option<WakeEvent>> {
    static MAIN_WAKE: OnceLock<Mutex<Option<WakeEvent>>> = OnceLock::new();
    MAIN_WAKE.get_or_init(|| Mutex::new(None))
}

/// Install (or clear) the runtime's main wake event. Safe to call repeatedly,
/// including from tests; `None` disables [`signal_main_wake`].
pub fn set_main_wake(event: Option<WakeEvent>) {
    *lock(main_wake_slot()) = event;
}

/// Signal the installed main wake event, if any. Best-effort: a no-op when the
/// runtime has not installed one (or already cleared it), never panics.
///
/// Call this *after* enqueueing the payload on its channel so a runtime waking
/// from `wait` is guaranteed to observe the event.
pub fn signal_main_wake() {
    if let Some(event) = lock(main_wake_slot()).as_ref() {
        event.signal();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::wide;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
    use windows::core::PCWSTR;

    fn unique_event_name(tag: &str) -> String {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        format!(
            "Local\\SmoothScrollPlatformWakeTest-{tag}-{}-{n}-{nanos}",
            std::process::id()
        )
    }

    #[test]
    fn unnamed_wake_signals_times_out_and_auto_resets() {
        let event = WakeEvent::new().expect("unnamed event");

        // Initially unsignaled: non-blocking poll and a bounded wait both miss.
        assert!(!event.wait(0), "new event must start unsignaled");
        let started = Instant::now();
        assert!(
            !event.wait(30),
            "wait must time out while the event is unsignaled"
        );
        assert!(
            started.elapsed() >= Duration::from_millis(20),
            "bounded wait must actually wait for its timeout"
        );

        // One signal wakes exactly one wait; auto-reset clears it immediately.
        event.signal();
        assert!(event.wait(1000), "signal must wake the waiter");
        assert!(
            !event.wait(0),
            "auto-reset event must be unsignaled after a successful wait"
        );

        // A signal before the wait is remembered until consumed (sticky until
        // one waiter takes it).
        event.signal();
        event.signal();
        assert!(event.wait(1000));
        assert!(!event.wait(0), "multiple signals collapse into one wakeup");

        // Shared-clone semantics: signalling a clone wakes the original.
        let clone = event.clone();
        clone.signal();
        assert!(event.wait(1000), "clones must share one kernel event");
        event.signal();
        assert!(clone.wait(1000), "clone must observe the original's signal");
    }

    #[test]
    fn named_wake_open_or_create_shares_event_across_handles() {
        let name = unique_event_name("named");
        let first = WakeEvent::open_or_create(&name).expect("first handle");
        let second = WakeEvent::open_or_create(&name).expect("second handle");

        // Both handles name the same initially-unsignaled event.
        assert!(!first.wait(0));
        assert!(!second.wait(0));

        second.signal();
        assert!(first.wait(1000), "second handle must wake the first");
        assert!(
            !first.wait(0),
            "auto-reset must clear the shared event after the wait"
        );

        first.signal();
        assert!(second.wait(1000), "first handle must wake the second");
        assert!(!second.wait(0));

        // A third `open_or_create` attaches to the same existing event.
        let third = WakeEvent::open_or_create(&name).expect("third handle");
        third.signal();
        assert!(first.wait(1000), "reopened name must share the event");
    }

    #[test]
    fn main_wake_hook_signals_installed_event_and_clears() {
        // No event installed: signalling is a harmless no-op.
        set_main_wake(None);
        signal_main_wake();

        let event = WakeEvent::new().expect("main wake event");
        set_main_wake(Some(event.clone()));
        signal_main_wake();
        assert!(
            event.wait(1000),
            "signal_main_wake must signal the installed event"
        );

        // A second signal consumed by the event's own waiter; clearing the
        // hook must make later `signal_main_wake` calls no-ops.
        set_main_wake(None);
        signal_main_wake();
        assert!(
            !event.wait(30),
            "signal_main_wake must not signal after the hook is cleared"
        );

        // Replacing with a fresh event routes signals to the new one only.
        let replacement = WakeEvent::new().expect("replacement event");
        set_main_wake(Some(replacement.clone()));
        signal_main_wake();
        assert!(replacement.wait(1000));
        assert!(
            !event.wait(0),
            "the previous event must no longer receive main wake signals"
        );

        set_main_wake(None);
        signal_main_wake();
        assert!(!replacement.wait(0));
    }

    /// F-03 root cause (pure): the immediate-wake spin guard backs off after a
    /// burst of near-instant signaled waits, grows the sleep exponentially up
    /// to the cap, and resets on any timeout / slow wait / explicit poll.
    #[test]
    fn spin_guard_backs_off_on_repeated_immediate_wakes_and_resets() {
        let mut state = SpinState::default();
        let fast = Duration::from_micros(10);

        // Explicit non-blocking polls are caller-driven and never count.
        assert_eq!(
            spin_guard_after_wait(&mut state, true, Duration::from_nanos(1), 0),
            None
        );
        assert_eq!((state.instant_wakes, state.backoff_shift), (0, 0));

        // A burst of 7 immediate wakes is tolerated; the 8th backs off 1 ms.
        for i in 0..(SPIN_WAKES_BEFORE_BACKOFF - 1) {
            assert_eq!(
                spin_guard_after_wait(&mut state, true, fast, 1_000),
                None,
                "immediate wake {i} must not back off yet"
            );
        }
        assert_eq!(
            spin_guard_after_wait(&mut state, true, fast, 1_000),
            Some(Duration::from_millis(1))
        );
        // Subsequent bursts double the backoff: 2, 4, 8, 16, 32, 64, 64 ms.
        let mut expected = 2u64;
        for _ in 0..6 {
            for _ in 0..(SPIN_WAKES_BEFORE_BACKOFF - 1) {
                assert_eq!(spin_guard_after_wait(&mut state, true, fast, 1_000), None);
            }
            assert_eq!(
                spin_guard_after_wait(&mut state, true, fast, 1_000),
                Some(Duration::from_millis(expected))
            );
            expected = (expected * 2).min(64);
        }

        // A normal timeout resets burst count and backoff.
        assert_eq!(
            spin_guard_after_wait(&mut state, false, Duration::from_millis(100), 1_000),
            None
        );
        assert_eq!((state.instant_wakes, state.backoff_shift), (0, 0));

        // A signaled wait at/above the threshold (legitimate slow wake) resets.
        for _ in 0..3 {
            assert_eq!(spin_guard_after_wait(&mut state, true, fast, 1_000), None);
        }
        assert_eq!(
            spin_guard_after_wait(&mut state, true, INSTANT_WAKE_THRESHOLD, 1_000),
            None
        );
        assert_eq!((state.instant_wakes, state.backoff_shift), (0, 0));
    }

    /// F-03 defence in depth (Windows integration): if an event that does spin
    /// is wrapped directly (e.g. a pre-existing auto-reset event kept signaled
    /// by a peer, or a manual-reset handle opened by other means), repeated
    /// waits are still bounded while reporting the signaled state. The
    /// `open_or_create` rejection of pre-created manual-reset objects is covered
    /// by the tests below.
    #[test]
    fn manual_reset_forever_signaled_event_is_backed_off_not_spun() {
        use windows::Win32::System::Threading::{CreateEventW, SetEvent};

        let name = unique_event_name("manual-reset-spin");
        let wname = wide(&name);
        // SAFETY: valid name and attributes; handle closed below.
        let raw = unsafe { CreateEventW(None, true, false, PCWSTR(wname.as_ptr())) }
            .expect("manual-reset event");
        // SAFETY: valid event handle.
        unsafe { SetEvent(raw) }.expect("set manual-reset event");

        // Wrap the hostile handle directly (bypassing `open_or_create`'s
        // rejection) so the spin guard itself is exercised.
        let wake = WakeEvent::from_handle(raw).expect("wrap raw handle");
        // First wait returns immediately (already signaled) and counts as one
        // immediate wake; then 40 more waits contain five full bursts, so the
        // guard inserts 1+2+4+8+16 = 31 ms of backoff sleeps.
        assert!(wake.wait(1_000), "pre-signaled manual-reset event wakes");
        let started = Instant::now();
        let mut all_signaled = true;
        for _ in 0..40 {
            all_signaled &= wake.wait(1_000);
        }
        let elapsed = started.elapsed();
        assert!(all_signaled, "manual-reset event stays signaled");
        assert!(
            elapsed >= Duration::from_millis(20),
            "spin guard must insert backoff sleeps between bursts, took {elapsed:?}"
        );
        assert!(
            elapsed < Duration::from_secs(2),
            "spin guard must keep repeated waits bounded, took {elapsed:?}"
        );
        // Cleanup: dropping the wrapped event closes the raw handle and the
        // unique name is destroyed.
        drop(wake);
    }

    /// PS-9: a pre-created **manual-reset** named event (signaled or not) is
    /// rejected by `open_or_create`; the caller gets a private auto-reset event
    /// instead, so signals to the hostile name cannot wake or spin it, while
    /// in-process signalling on the returned handle still works.
    #[test]
    fn preexisting_manual_reset_event_is_rejected_and_private_event_returned() {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Threading::{CreateEventW, SetEvent};

        for presignaled in [false, true] {
            let tag = if presignaled {
                "signaled"
            } else {
                "unsignaled"
            };
            let name = unique_event_name(&format!("hostile-manual-{tag}"));
            let wname = wide(&name);
            // SAFETY: valid name/attributes; handle closed below.
            let hostile = unsafe { CreateEventW(None, true, false, PCWSTR(wname.as_ptr())) }
                .expect("manual-reset event");
            if presignaled {
                // SAFETY: valid event handle.
                unsafe { SetEvent(hostile) }.expect("set manual-reset event");
            }
            let opened = open_wake(&name);
            let wake = match opened {
                WakeOpen::PrivateFallback(event) => event,
                WakeOpen::Shared(_) => panic!("{tag}: hostile manual-reset must not be Shared"),
                WakeOpen::Unavailable => panic!("{tag}: fallback event must be created"),
            };
            // The probe must restore the hostile object's pre-existing state:
            // an unsignaled manual-reset object stays unsignaled, a signaled one
            // stays signaled.
            let draft = unsafe { WaitForSingleObject(hostile, 0) };
            if presignaled {
                assert_eq!(
                    draft, WAIT_OBJECT_0,
                    "{tag}: pre-signaled hostile object must remain signaled"
                );
            } else {
                assert_ne!(
                    draft, WAIT_OBJECT_0,
                    "{tag}: probe must reset an unsignaled hostile manual-reset object"
                );
            }
            // Returned event behaves as a private auto-reset event.
            wake.signal();
            assert!(
                wake.wait(1_000),
                "{tag}: the private fallback must deliver its own signal"
            );
            assert!(
                !wake.wait(0),
                "{tag}: the fallback must auto-reset after one wait"
            );

            // Signals to the hostile named object never reach the fallback.
            // SAFETY: valid name; opens the existing manual-reset object.
            let hostile2 = unsafe { CreateEventW(None, false, false, PCWSTR(wname.as_ptr())) }
                .expect("second handle to hostile event");
            // SAFETY: valid event handle.
            unsafe { SetEvent(hostile2) }.expect("re-signal hostile event");
            assert!(
                !wake.wait(40),
                "{tag}: a signal on the hostile named event must not wake the private fallback"
            );
            // The hostile manual-reset object itself is still signaled.
            // SAFETY: non-blocking poll on a valid handle.
            assert_eq!(
                unsafe { WaitForSingleObject(hostile2, 0) },
                WAIT_OBJECT_0,
                "{tag}: hostile object must be signaled after the test sets it"
            );
            // SAFETY: both handles owned by this test.
            unsafe {
                let _ = CloseHandle(hostile);
                let _ = CloseHandle(hostile2);
            }
            drop(wake);
        }
    }

    /// `open_wake` reports Shared for a fresh/legitimate auto-reset name,
    /// PrivateFallback for a hostile pre-created manual-reset object, and keeps
    /// the wrapper `WakeEvent::open_or_create` working for both.
    #[test]
    fn open_wake_classifies_shared_fresh_and_private_fallback() {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Threading::CreateEventW;

        let fresh_name = unique_event_name("open-wake-fresh");
        let first = match open_wake(&fresh_name) {
            WakeOpen::Shared(event) => event,
            WakeOpen::PrivateFallback(_) => panic!("fresh name must be Shared"),
            WakeOpen::Unavailable => panic!("fresh name must create an event"),
        };
        // A second opener attaches to the same shared auto-reset event.
        let second = match open_wake(&fresh_name) {
            WakeOpen::Shared(event) => event,
            WakeOpen::PrivateFallback(_) => panic!("existing auto-reset must be Shared"),
            WakeOpen::Unavailable => panic!("existing auto-reset must open"),
        };
        second.signal();
        assert!(first.wait(1_000), "shared handles must share one event");

        // Hostile manual-reset name -> PrivateFallback, and the wrapper still
        // returns the private fallback (not the hostile object).
        let hostile_name = unique_event_name("open-wake-hostile");
        let wname = wide(&hostile_name);
        let hostile = unsafe { CreateEventW(None, true, false, PCWSTR(wname.as_ptr())) }
            .expect("manual-reset event");
        let fallback = match open_wake(&hostile_name) {
            WakeOpen::PrivateFallback(event) => event,
            WakeOpen::Shared(_) => panic!("hostile manual-reset must not be Shared"),
            WakeOpen::Unavailable => panic!("private fallback must be created"),
        };
        fallback.signal();
        assert!(fallback.wait(1_000));
        assert!(!fallback.wait(0));
        let wrapped = WakeEvent::open_or_create(&hostile_name)
            .expect("wrapper must still return the private fallback");
        wrapped.signal();
        assert!(wrapped.wait(1_000));
        unsafe {
            let _ = CloseHandle(hostile);
        }
    }

    /// PS-9: a legitimate pre-existing **auto-reset** named event is still
    /// shared, and the open probe preserves a startup signal that was pending
    /// before the second opener attached (consume + restore).
    #[test]
    fn preexisting_auto_reset_event_is_trusted_and_pending_signal_preserved() {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Threading::{CreateEventW, SetEvent};

        let name = unique_event_name("preexisting-auto-reset");
        let wname = wide(&name);
        // SAFETY: valid name/attributes; handle closed below.
        let raw = unsafe { CreateEventW(None, false, false, PCWSTR(wname.as_ptr())) }
            .expect("auto-reset event");
        // A startup signal is already pending when the second opener attaches.
        // SAFETY: valid event handle.
        unsafe { SetEvent(raw) }.expect("set auto-reset event");

        let wake = WakeEvent::open_or_create(&name).expect("existing auto-reset must be trusted");
        // The probe consumed and restored the pending signal: it still wakes
        // exactly once.
        assert!(
            wake.wait(1_000),
            "pending startup signal must survive the open probe"
        );
        assert!(!wake.wait(0), "auto-reset must clear after the wait");
        // The returned handle is the shared named event: signals cross both
        // handles.
        // SAFETY: valid event handle.
        unsafe { SetEvent(raw) }.expect("signal via raw handle");
        assert!(wake.wait(1_000), "raw handle must wake the opened event");
        wake.signal();
        // SAFETY: valid handle and bounded wait.
        assert_eq!(
            unsafe { WaitForSingleObject(raw, 1_000) },
            WAIT_OBJECT_0,
            "opened event must wake the raw handle"
        );
        drop(wake);
        // SAFETY: `raw` is owned by this test and not used afterwards.
        unsafe {
            let _ = CloseHandle(raw);
        }
    }
}
