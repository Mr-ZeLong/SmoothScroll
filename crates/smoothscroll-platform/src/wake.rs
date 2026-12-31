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
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForSingleObject};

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
    pub fn open_or_create(name: &str) -> Option<Self> {
        let wname = wide(name);
        // SAFETY: `wname` is NUL-terminated and outlives the call; auto-reset,
        // initially unsignaled.
        let handle = unsafe { CreateEventW(None, false, false, PCWSTR(wname.as_ptr())) }.ok()?;
        Self::from_handle(handle)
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

    /// F-03 root cause (Windows integration): a pre-created, permanently
    /// signaled **manual-reset** event with the same name is opened by
    /// `open_or_create` (its auto-reset flag is ignored for an existing event).
    /// Without the spin guard every wait returns instantly and a main loop would
    /// spin at 100 %; with the guard, repeated waits are bounded while still
    /// reporting the signaled state.
    #[test]
    fn manual_reset_forever_signaled_event_is_backed_off_not_spun() {
        use windows::Win32::Foundation::CloseHandle;
        use windows::Win32::System::Threading::{CreateEventW, SetEvent};

        let name = unique_event_name("manual-reset-spin");
        let wname = wide(&name);
        // SAFETY: valid name and attributes; handle closed below.
        let raw = unsafe { CreateEventW(None, true, false, PCWSTR(wname.as_ptr())) }
            .expect("manual-reset event");
        // SAFETY: valid event handle.
        unsafe { SetEvent(raw) }.expect("set manual-reset event");

        let wake = WakeEvent::open_or_create(&name).expect("opens existing event");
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
        // Cleanup: closing both handles destroys the unique named event.
        drop(wake);
        // SAFETY: `raw` is owned by this test and not used afterwards.
        unsafe {
            let _ = CloseHandle(raw);
        }
    }
}
