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

use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Threading::{CreateEventW, SetEvent, WaitForSingleObject};

use crate::util::{lock, wide};

/// Inner kernel handle; `Arc`-shared by clones and closed on the last drop.
struct WakeEventInner {
    /// Raw `HANDLE` stored as `isize` so `WakeEvent` is `Send + Sync` without
    /// relying on `windows` handle auto-traits.
    handle: isize,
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
    pub fn wait(&self, timeout_ms: u32) -> bool {
        // SAFETY: `raw()` is a live event handle owned by `self`.
        let result = unsafe { WaitForSingleObject(self.raw(), timeout_ms) };
        result == WAIT_OBJECT_0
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
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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
}
