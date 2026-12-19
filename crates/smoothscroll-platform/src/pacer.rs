//! Frame pacer thread: compositor (`DwmFlush`) or high-resolution waitable
//! timer pacing, calling the closure once per display refresh.
//!
//! `stop()` signals a manual-reset event and joins, so it returns within one
//! frame in compositor mode (DwmFlush latency, ~1-17 ms on a live desktop) and
//! within a couple of milliseconds in timer mode. The join is bounded: if the
//! thread does not acknowledge within [`STOP_JOIN_TIMEOUT_MS`] (e.g. DWM stopped
//! composing while the pacer was inside `DwmFlush`), the thread is detached and
//! its event handles are intentionally leaked so a blocked call can never
//! deadlock shutdown or a pacer restart. If `DwmFlush` fails (DWM
//! composition disabled/unavailable, e.g. some VMs/RDP sessions), the
//! compositor mode falls back to the high-resolution waitable timer
//! automatically. If the high-resolution timer cannot be created (pre-Windows
//! 10 1803), a `timeBeginPeriod(1)` + `Sleep` loop is used.
//!
//! When a [`PacerWake`] + active flag are supplied, the pacer is **idle-gated**:
//! it calls `DwmFlush`/timer waits only while motion is active and blocks on a
//! manual wake event otherwise. A resident tray runtime must not call
//! `DwmFlush` 160 times a second all day: that keeps requesting DWM
//! composition from a background process and was observed to make typing,
//! cursor movement and app clicks hitch system-wide. If the wake event could
//! not be created, the pacer degrades to a low-rate idle poll of the active flag
//! ([`IDLE_POLL_MS`]) and still never calls `DwmFlush`/timer waits while idle.

use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Media::{timeBeginPeriod, timeEndPeriod};
use windows::Win32::System::Threading::{
    CancelWaitableTimer, CreateEventW, CreateWaitableTimerExW, SetEvent, SetWaitableTimerEx, Sleep,
    WaitForMultipleObjects, WaitForSingleObject, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, INFINITE,
    TIMER_ALL_ACCESS,
};

use crate::{Pacer, PacerMode};

const FALLBACK_SLEEP_SLICE_MS: u32 = 2;
/// Idle poll interval used when no wake event is available (degraded mode). The
/// pacer checks `active` at this cadence instead of running `DwmFlush`/timer
/// frames continuously; it is never used while a wake event exists.
const IDLE_POLL_MS: u32 = 25;
/// How long `stop()` waits for the pacer thread to acknowledge the stop event
/// before detaching it. Normal stops (gate wait, timer wait, or a healthy
/// `DwmFlush`) acknowledge within one frame; the timeout only triggers when
/// `DwmFlush` itself is stuck because DWM stopped composing (locked session,
/// display off, disconnected RDP, hung driver).
const STOP_JOIN_TIMEOUT_MS: u32 = 2000;

/// Auto-reset wake event shared between the engine worker (which signals it
/// whenever a wheel starts/retargets motion) and the pacer (which blocks on it
/// while no motion is active). Cheap to clone; the underlying event is closed
/// when the last clone is dropped.
#[derive(Clone)]
pub struct PacerWake {
    inner: Arc<WakeInner>,
}

struct WakeInner {
    raw: isize,
}

// SAFETY: the event handle is a kernel object valid across threads; access is
// only through `SetEvent`/wait APIs.
unsafe impl Send for WakeInner {}
unsafe impl Sync for WakeInner {}

impl Drop for WakeInner {
    fn drop(&mut self) {
        if self.raw != 0 {
            // SAFETY: this is the last Arc clone, so the event is no longer used.
            unsafe {
                let _ = CloseHandle(HANDLE(self.raw as *mut c_void));
            }
        }
    }
}

impl PacerWake {
    /// Create an auto-reset, initially non-signalled wake event. Returns
    /// `None` if the OS refuses to create it (callers then get a low-rate
    /// idle-polling pacer rather than an ungated continuous `DwmFlush` loop).
    pub fn new() -> Option<Self> {
        // SAFETY: unnamed auto-reset event, initially non-signalled; closed in
        // `WakeInner::drop`.
        let event = unsafe { CreateEventW(None, false, false, PCWSTR::null()) }.ok()?;
        if event.0.is_null() {
            return None;
        }
        Some(Self {
            inner: Arc::new(WakeInner {
                raw: event.0 as isize,
            }),
        })
    }

    fn handle(&self) -> HANDLE {
        HANDLE(self.inner.raw as *mut c_void)
    }

    /// Wake the pacer from its idle wait. Safe to call from any thread at any
    /// time; the signal is remembered until consumed.
    pub fn signal(&self) {
        // SAFETY: valid event handle held by `WakeInner`.
        unsafe {
            let _ = SetEvent(self.handle());
        }
    }
}

/// Idle gate: while `active` is false the pacer blocks on `[stop, wake]`
/// instead of calling `DwmFlush` or arming the frame timer. When `wake` is
/// `None` (event creation failed) the gate polls `active` at [`IDLE_POLL_MS`]
/// and still wakes immediately on stop.
struct Gate {
    active: Arc<AtomicBool>,
    wake: Option<PacerWake>,
}

impl Gate {
    fn is_active(&self) -> bool {
        self.active.load(Ordering::Acquire)
    }

    /// True when the pacer should stop (stop event signalled).
    fn wait(&self, stop_event: HANDLE) -> bool {
        if let Some(wake) = &self.wake {
            let handles = [stop_event, wake.handle()];
            // SAFETY: both handles are valid for the wait; INFINITE is
            // intentional (a wheel signal or stop event always wakes this wait).
            let wait = unsafe { WaitForMultipleObjects(&handles, false, INFINITE) };
            match wait.0 {
                0 => true,  // stop_event
                1 => false, // wake_event
                // Unexpected wait failure: avoid a busy spin, poll stop at ~5 ms.
                _ => stop_wait(stop_event, 5),
            }
        } else {
            // Degraded mode (no wake event): poll the active flag at a low rate
            // instead of falling back to continuous DwmFlush/timer wakeups.
            stop_wait(stop_event, IDLE_POLL_MS)
        }
    }
}

fn stop_requested(stop_event: HANDLE) -> bool {
    // SAFETY: valid manual-reset event handle; zero timeout is a poll.
    unsafe { WaitForSingleObject(stop_event, 0) == WAIT_OBJECT_0 }
}

fn clamp_hz(refresh_hz: u32) -> u32 {
    match refresh_hz {
        0 => 60,
        hz => hz.clamp(1, 1000),
    }
}

/// Wait on `stop_event` for at most `ms`; true when stop was signalled.
fn stop_wait(stop_event: HANDLE, ms: u32) -> bool {
    // SAFETY: valid manual-reset event handle.
    unsafe { WaitForSingleObject(stop_event, ms) == WAIT_OBJECT_0 }
}

fn timer_loop<F: FnMut()>(
    hz: u32,
    stop_event: HANDLE,
    gate: &Option<Gate>,
    on_tick: &mut F,
) {
    let period_100ns = -(10_000_000i64 / hz as i64).max(1);
    // Prefer a high-resolution waitable timer (Windows 10 1803+).
    // SAFETY: optional name/timer attributes are null; handle is closed below.
    let timer = unsafe {
        CreateWaitableTimerExW(
            None,
            PCWSTR::null(),
            CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
            TIMER_ALL_ACCESS.0,
        )
    };
    if let Ok(timer) = timer {
        if !timer.0.is_null() {
            loop {
                if stop_requested(stop_event) {
                    break;
                }
                if let Some(g) = gate {
                    if !g.is_active() {
                        if g.wait(stop_event) {
                            break;
                        }
                        continue;
                    }
                }
                let due = period_100ns;
                // SAFETY: `due` is a relative 100 ns due time; no APC routine or
                // wake context is used. `timer` is valid until closed below.
                if unsafe { SetWaitableTimerEx(timer, &due, 0, None, None, None, 0) }.is_err() {
                    break;
                }
                // Wait for either the timer or the stop event, so `stop()` wakes
                // us immediately instead of waiting out the period.
                // SAFETY: both handles are valid; slice has two elements.
                let wait = unsafe { WaitForMultipleObjects(&[timer, stop_event], false, INFINITE) };
                if wait == WAIT_OBJECT_0 {
                    if stop_requested(stop_event) {
                        break;
                    }
                    on_tick();
                } else {
                    // Stop event signalled (WAIT_OBJECT_0 + 1) or wait failed.
                    break;
                }
            }
            // SAFETY: cancel and close the timer we created.
            unsafe {
                let _ = CancelWaitableTimer(timer);
                let _ = CloseHandle(timer);
            }
            return;
        }
    }

    // Fallback: 1 ms multimedia timer resolution + Sleep. Stop latency is one
    // sleep slice (~1-2 ms plus scheduler granularity).
    // SAFETY: timeBeginPeriod/timeEndPeriod are balanced around the loop.
    unsafe {
        let _ = timeBeginPeriod(1);
    }
    let period = Duration::from_nanos(1_000_000_000u64 / hz as u64);
    let mut next = Instant::now() + period;
    loop {
        if let Some(g) = gate {
            if !g.is_active() {
                if g.wait(stop_event) {
                    // SAFETY: balances the timeBeginPeriod(1) above.
                    unsafe {
                        let _ = timeEndPeriod(1);
                    }
                    return;
                }
                continue;
            }
        }
        // Sleep in short slices until the next deadline, checking stop between
        // slices so `stop()` is prompt.
        loop {
            if stop_requested(stop_event) {
                unsafe {
                    let _ = timeEndPeriod(1);
                }
                return;
            }
            let now = Instant::now();
            if now >= next {
                break;
            }
            let remaining = next - now;
            let ms = (remaining.as_millis() as u32).clamp(1, FALLBACK_SLEEP_SLICE_MS);
            // SAFETY: Sleep takes milliseconds; `stop_event` polled every slice.
            unsafe {
                Sleep(ms);
            }
        }
        on_tick();
        next += period;
        let now = Instant::now();
        if next + period < now {
            // Fell behind (e.g. debugger pause): resync instead of bursting.
            next = now + period;
        }
    }
}

fn pacer_thread<F: FnMut()>(
    mode: PacerMode,
    hz: u32,
    stop_event: HANDLE,
    gate: Option<Gate>,
    mut on_tick: F,
) {
    match mode {
        PacerMode::Timer => timer_loop(hz, stop_event, &gate, &mut on_tick),
        PacerMode::Compositor => {
            let mut errors = 0u32;
            let period_ms = (1000 / hz).max(1);
            loop {
                if stop_requested(stop_event) {
                    return;
                }
                // Idle-gated: block while no motion is active instead of
                // requesting DWM composition from the background all day.
                if let Some(g) = &gate {
                    if !g.is_active() {
                        if g.wait(stop_event) {
                            return;
                        }
                        continue;
                    }
                }
                // SAFETY: DwmFlush has no arguments; blocks until the next DWM
                // composition (or returns an error when DWM is unavailable).
                match unsafe { DwmFlush() } {
                    Ok(()) => {
                        errors = 0;
                    }
                    Err(_) => {
                        errors += 1;
                        if errors >= 2 {
                            // Compositor unavailable: fall back to the timer.
                            timer_loop(hz, stop_event, &gate, &mut on_tick);
                            return;
                        }
                        // Wait one period (interruptible by stop) before retrying
                        // so a broken compositor cannot busy-spin.
                        if stop_wait(stop_event, period_ms) {
                            return;
                        }
                        continue;
                    }
                }
                if stop_requested(stop_event) {
                    return;
                }
                if let Some(g) = &gate {
                    if !g.is_active() {
                        continue;
                    }
                }
                on_tick();
            }
        }
    }
}

/// Spawn a pacing thread calling `on_tick` at the display cadence.
///
/// In `Compositor` mode the thread waits on `DwmFlush` and automatically falls
/// back to the high-resolution timer when the compositor is unavailable. The
/// returned [`Pacer`] stops and joins the thread on `stop()`/drop.
///
/// When `active` + `wake` are supplied the pacer is idle-gated: it runs only
/// while `active` is true and blocks on the wake event otherwise, so an idle
/// runtime performs no `DwmFlush`/timer wakeups at all. Engine workers must
/// set `active` and signal `wake` (in that order) when motion starts.
pub fn spawn_pacer<F>(
    mode: PacerMode,
    refresh_hz: u32,
    active: Option<Arc<AtomicBool>>,
    wake: Option<PacerWake>,
    on_tick: F,
) -> Pacer
where
    F: FnMut() + Send + 'static,
{
    let hz = clamp_hz(refresh_hz);
    // `Some(active)` without a wake event still yields a gate (low-rate poll),
    // so a missing event never silently reverts to an ungated DwmFlush loop.
    // `active: None` is the explicitly ungated form used by the platform probe.
    let gate = match active {
        Some(active) => Some(Gate { active, wake }),
        None => None,
    };
    // SAFETY: unnamed manual-reset, initially non-signalled event; closed in
    // stop_pacer or on spawn failure.
    let stop_event = match unsafe { CreateEventW(None, true, false, PCWSTR::null()) } {
        Ok(h) if !h.0.is_null() => h,
        _ => return dead_pacer(),
    };
    // SAFETY: second unnamed manual-reset event; signalled by the pacer thread
    // as its last action so `stop_pacer` can bound the join.
    let done_event = match unsafe { CreateEventW(None, true, false, PCWSTR::null()) } {
        Ok(h) if !h.0.is_null() => h,
        _ => {
            // SAFETY: stop_event was just created and the pacer was never spawned.
            let _ = unsafe { CloseHandle(stop_event) };
            return dead_pacer();
        }
    };
    let raw_event = stop_event.0 as isize;
    let raw_done = done_event.0 as isize;
    let join = match thread::Builder::new()
        .name("smoothscroll-pacer".to_owned())
        .spawn(move || {
            // SAFETY: `raw_event`/`raw_done` are the handles created above; they
            // stay open until `stop_pacer` has joined this thread (or are
            // intentionally leaked if the thread is detached after a timeout).
            let stop_event = HANDLE(raw_event as *mut c_void);
            struct DoneGuard(isize);
            impl Drop for DoneGuard {
                fn drop(&mut self) {
                    // SAFETY: the done event stays valid for the thread's whole
                    // lifetime (closed only after the thread has acknowledged).
                    let _ = unsafe { SetEvent(HANDLE(self.0 as *mut c_void)) };
                }
            }
            let _done = DoneGuard(raw_done);
            pacer_thread(mode, hz, stop_event, gate, on_tick);
        }) {
        Ok(join) => join,
        Err(_) => {
            // SAFETY: both events were created above and are no longer needed.
            unsafe {
                let _ = CloseHandle(stop_event);
                let _ = CloseHandle(done_event);
            }
            return dead_pacer();
        }
    };
    Pacer {
        stop_event: raw_event,
        done_event: raw_done,
        join: Some(join),
    }
}

fn dead_pacer() -> Pacer {
    Pacer {
        stop_event: 0,
        done_event: 0,
        join: None,
    }
}

/// Signal the event, wait (bounded) for the thread to exit, join it and close
/// the events. Idempotent.
///
/// If the thread does not exit within [`STOP_JOIN_TIMEOUT_MS`] (blocked in
/// `DwmFlush` because DWM stopped composing), the join handle is dropped (the
/// thread is detached) and the stop/done event handles are deliberately leaked:
/// the blocked thread may still touch them after waking, so closing them early
/// could hand it a reused handle. Shutdown and pacer restarts therefore never
/// hang on a stuck compositor call.
pub(crate) fn stop_pacer(pacer: &mut Pacer) {
    if let Some(join) = pacer.join.take() {
        let raw = pacer.stop_event;
        let raw_done = pacer.done_event;
        if raw != 0 {
            // SAFETY: handle was created in spawn_pacer and not yet closed.
            let _ = unsafe { SetEvent(HANDLE(raw as *mut c_void)) };
        }
        let exited = if raw_done != 0 {
            // SAFETY: the done event is valid until this call closes it; the
            // thread only signals it on exit (or while it is being detached).
            unsafe {
                WaitForSingleObject(HANDLE(raw_done as *mut c_void), STOP_JOIN_TIMEOUT_MS)
                    == WAIT_OBJECT_0
            }
        } else {
            true
        };
        if exited {
            let _ = join.join();
            if raw != 0 {
                // SAFETY: thread has exited; close the event handle exactly once.
                let _ = unsafe { CloseHandle(HANDLE(raw as *mut c_void)) };
            }
            if raw_done != 0 {
                // SAFETY: thread has exited; close the done event exactly once.
                let _ = unsafe { CloseHandle(HANDLE(raw_done as *mut c_void)) };
            }
        } else {
            // Thread is stuck (e.g. DwmFlush waiting for a composition that DWM
            // is no longer producing). Detach and leak the event handles so the
            // blocked call cannot deadlock shutdown or a pacer restart; the
            // thread exits on its own once the blocking call returns and sees
            // the stop event.
            drop(join);
        }
        pacer.stop_event = 0;
        pacer.done_event = 0;
    } else if pacer.stop_event != 0 {
        // Defensive: no join handle but a live event (should not happen).
        // SAFETY: close the event handle exactly once.
        let _ = unsafe { CloseHandle(HANDLE(pacer.stop_event as *mut c_void)) };
        pacer.stop_event = 0;
        if pacer.done_event != 0 {
            // SAFETY: close the done event handle exactly once.
            let _ = unsafe { CloseHandle(HANDLE(pacer.done_event as *mut c_void)) };
            pacer.done_event = 0;
        }
    }
}

impl Drop for Pacer {
    fn drop(&mut self) {
        stop_pacer(self);
    }
}
