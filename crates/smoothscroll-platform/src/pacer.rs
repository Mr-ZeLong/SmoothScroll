//! Frame pacer thread: compositor (`DwmFlush`) or high-resolution waitable
//! timer pacing, calling the closure once per display refresh.
//!
//! `stop()` signals a manual-reset event and joins, so it returns within one
//! frame in compositor mode (DwmFlush latency, ~1-17 ms on an active desktop)
//! and within a couple of milliseconds in timer mode. The join is bounded: if
//! the thread does not acknowledge within [`STOP_JOIN_TIMEOUT_MS`] (e.g. DWM
//! stopped composing while the pacer was inside `DwmFlush`), the thread is
//! detached. The stop/done event handles are owned by a shared `Arc`
//! ([`PacerEvents`]) held by both the `Pacer` handle and the pacer thread's
//! exit guard; on detach the handle drops its reference and the detached
//! thread releases the last reference (closing both handles) when it exits, so
//! a blocked call can never deadlock shutdown or a pacer restart and the
//! handles are not leaked.
//!
//! If `DwmFlush` fails twice (DWM composition unavailable, e.g. some VMs/RDP
//! sessions), compositor mode falls back to the high-resolution timer and keeps
//! pacing at `refresh_hz`. The timer fallback retries `DwmFlush` about every
//! [`COMPOSITOR_RETRY_PERIOD`] while motion is active and returns to compositor
//! pacing as soon as a retry succeeds; the retry never runs while idle-gated. If
//! the high-resolution timer cannot be created (pre-Windows 10 1803), a
//! `timeBeginPeriod(1)` + `Sleep` loop is used.
//!
//! When a [`PacerWake`] + active flag are supplied, the pacer is **idle-gated**:
//! it calls `DwmFlush`/timer waits only while motion is active and blocks on a
//! manual wake event otherwise. A resident tray runtime must not call
//! `DwmFlush` 160 times a second all day: that keeps requesting DWM
//! composition from a background process and was observed to make typing,
//! cursor movement and app clicks hitch system-wide. If the wake event could
//! not be created, the pacer degrades to a low-rate idle poll of the active flag
//! ([`IDLE_POLL_MS`]) and still never calls `DwmFlush`/timer waits while idle.
//!
//! Test seam (probe-only `test-seams` feature): `SMOOTHSCROLL_TEST_FORCE_COMPOSITOR_FAIL_MS`
//! (read once per compositor pacer thread) makes `DwmFlush` count as failing
//! for that many milliseconds so `platform_probe --pacer-only` can exercise the
//! fallback + retry path while the real DWM is healthy. Release builds ignore
//! the environment variable entirely (the feature is enabled only by the
//! platform probe crate).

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
/// While in timer fallback (compositor unavailable), how often the pacer probes
/// `DwmFlush` again while motion is active. A successful probe returns to
/// compositor pacing; idle-gated periods never probe.
const COMPOSITOR_RETRY_PERIOD: Duration = Duration::from_secs(2);
/// Test-only env seam (probe-only `test-seams` feature): an integer "N" makes the first N ms
/// of a compositor pacer thread behave as if `DwmFlush` fails, so the timer
/// fallback and its compositor retry can be exercised deterministically without
/// disabling DWM. Read once per compositor pacer thread; a missing or malformed
/// value is ignored and builds without the feature never honor it.
#[cfg(feature = "test-seams")]
const TEST_FORCE_COMPOSITOR_FAIL_ENV: &str = "SMOOTHSCROLL_TEST_FORCE_COMPOSITOR_FAIL_MS";

/// Shared owner of the pacer's stop and done kernel event handles.
///
/// The `Pacer` handle and the pacer thread's `DoneGuard` each hold an `Arc`
/// clone. Normal stop joins the thread and both owners drop, closing the
/// handles. On a bounded stop timeout the `Pacer` handle drops its clone (the
/// thread is detached), and the detached thread closes the handles when it
/// eventually exits; the handles are never leaked while the thread is alive
/// and are closed as soon as it finishes.
pub(crate) struct PacerEvents {
    stop: isize,
    done: isize,
}

impl PacerEvents {
    fn stop_handle(&self) -> HANDLE {
        HANDLE(self.stop as *mut c_void)
    }

    fn done_handle(&self) -> HANDLE {
        HANDLE(self.done as *mut c_void)
    }
}

impl Drop for PacerEvents {
    fn drop(&mut self) {
        // SAFETY: these are the two unnamed events created in `spawn_pacer`,
        // owned by this Arc and closed exactly once on the last drop (after the
        // pacer thread has exited or been detached with its own Arc gone).
        unsafe {
            if self.stop != 0 {
                let _ = CloseHandle(self.stop_handle());
            }
            if self.done != 0 {
                let _ = CloseHandle(self.done_handle());
            }
        }
    }
}

/// Test-only seam: when set, the next pacer thread panics at startup so the
/// exit/panic state-clearing path (`DoneGuard`) is exercised deterministically
/// (including when `DwmFlush` would block on a locked desktop).
#[cfg(test)]
static TEST_FORCE_THREAD_PANIC: AtomicBool = AtomicBool::new(false);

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

/// Frame period for `hz` in nanoseconds (rounded to the nearest nanosecond and
/// at least 1 ns). For typical refresh rates this matches `1/hz` to well under
/// one nanosecond per frame.
fn frame_period(hz: u32) -> Duration {
    let hz = u64::from(hz.max(1));
    Duration::from_nanos(((1_000_000_000u64 + hz / 2) / hz).max(1))
}

/// Convert a remaining wait into a negative relative 100 ns due time for
/// `SetWaitableTimerEx` (`lpDueTime` is signed: negative means relative).
///
/// Rounds up so a sub-100 ns remainder still waits one tick, and never returns
/// 0 (a zero due time would be an absolute 1601-01-01 time, i.e. already
/// elapsed, not "now").
fn relative_due_100ns(remaining: Duration) -> i64 {
    let nanos = remaining.as_nanos();
    let units = nanos.saturating_add(99) / 100;
    let units = units.clamp(1, i64::MAX as u128) as i64;
    -units
}

/// How many frame periods late a timer wake may be before the deadline is
/// re-anchored to `fired_at + period` instead of catching up.
///
/// Keeping the previous phase for up to two periods lets [`deadline_before_arm`]
/// absorb a single >1-period scheduling hiccup with at most one immediate
/// catch-up tick (then the cadence resumes), instead of permanently dropping a
/// frame whenever a wake lands just past one period. Beyond two periods the
/// missed phase is skipped rather than bursting.
const RESYNC_AFTER_PERIODS: u32 = 2;

/// Next timer deadline after a wake at `fired_at`: keep the cadence anchored
/// to the previous deadline (`deadline + period`) so wake latency does not
/// accumulate, unless the wake is more than [`RESYNC_AFTER_PERIODS`] periods
/// late; then skip the missed phase and resync to `fired_at + period` instead
/// of emitting a catch-up burst.
fn next_deadline_after_wake(deadline: Instant, fired_at: Instant, period: Duration) -> Instant {
    if fired_at.saturating_duration_since(deadline) > period.saturating_mul(RESYNC_AFTER_PERIODS) {
        fired_at + period
    } else {
        deadline + period
    }
}

/// Pre-arm resync: if `now` is already at least one full period past
/// `deadline` (e.g. a slow `on_tick`, a compositor probe, or preemption), move
/// the deadline to `now + period` rather than arming an already-expired timer
/// and catching up in a burst.
fn deadline_before_arm(deadline: Instant, now: Instant, period: Duration) -> Instant {
    if now >= deadline + period {
        now + period
    } else {
        deadline
    }
}

/// Wait on `stop_event` for at most `ms`; true when stop was signalled.
fn stop_wait(stop_event: HANDLE, ms: u32) -> bool {
    // SAFETY: valid manual-reset event handle.
    unsafe { WaitForSingleObject(stop_event, ms) == WAIT_OBJECT_0 }
}

/// Cancels and closes a waitable timer on every exit path (stop, error, panic).
struct TimerHandle(HANDLE);
impl Drop for TimerHandle {
    fn drop(&mut self) {
        // SAFETY: `self.0` was created by CreateWaitableTimerExW and is owned here.
        unsafe {
            let _ = CancelWaitableTimer(self.0);
            let _ = CloseHandle(self.0);
        }
    }
}

/// Balances `timeBeginPeriod(1)` / `timeEndPeriod(1)` on every exit path of the
/// Sleep fallback (including early stop and panic unwinds).
struct TimePeriod;
impl TimePeriod {
    fn begin() -> Self {
        // SAFETY: balanced by `timeEndPeriod(1)` in Drop.
        let _ = unsafe { timeBeginPeriod(1) };
        Self
    }
}
impl Drop for TimePeriod {
    fn drop(&mut self) {
        // SAFETY: balances `TimePeriod::begin`.
        let _ = unsafe { timeEndPeriod(1) };
    }
}

/// Forced-failure deadline for the test seam; honored only when the probe-only
/// `test-seams` feature is enabled, always `None` otherwise (even if the env
/// var is set).
fn forced_failure_until() -> Option<Instant> {
    #[cfg(feature = "test-seams")]
    {
        std::env::var(TEST_FORCE_COMPOSITOR_FAIL_ENV)
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .filter(|ms| *ms > 0)
            .map(|ms| Instant::now() + Duration::from_millis(ms))
    }
    #[cfg(not(feature = "test-seams"))]
    {
        None
    }
}

/// True when DWM composition completed a frame (`DwmFlush` succeeded), or when
/// the test seam is still inside its forced-failure window. `false` means
/// compositor pacing is unavailable right now.
fn compositor_flush(fail_before: Option<Instant>) -> bool {
    if let Some(deadline) = fail_before {
        if Instant::now() < deadline {
            return false;
        }
    }
    // SAFETY: DwmFlush takes no arguments; Ok awaits the next composition (a
    // frame boundary), Err reports that DWM composition is unavailable.
    unsafe { DwmFlush() }.is_ok()
}

/// Timer pacing loop. Returns `true` only when `retry_compositor` is set and the
/// periodic `DwmFlush` probe succeeded (caller resumes compositor pacing);
/// `false` when stopped or the timer could not run.
///
/// Pacing is deadline-based: the high-resolution waitable timer is armed for
/// `next_deadline - now` and each wake advances the deadline by one `period`
/// (anchored to the previous deadline), so wake/arming latency does not
/// accumulate into a systematically slow cadence. A wake up to two periods late
/// is caught up with at most one immediate tick; a wake more than two periods
/// late resyncs instead of bursting. Waking from the idle gate re-anchors to
/// `now + period`.
///
/// The compositor probe runs only after the idle gate (never while inactive)
/// and at most once per [`COMPOSITOR_RETRY_PERIOD`]. A successful probe counts
/// as that frame's pacing (it waits for one composition and ticks), keeping the
/// frame cadence continuous across the switch back to `DwmFlush`.
fn timer_loop<F: FnMut()>(
    hz: u32,
    stop_event: HANDLE,
    gate: &Option<Gate>,
    on_tick: &mut F,
    retry_compositor: bool,
    fail_before: Option<Instant>,
) -> bool {
    let period = frame_period(hz);
    // Prefer a high-resolution waitable timer (Windows 10 1803+).
    // SAFETY: optional name/timer attributes are null; the handle is owned by
    // the `TimerHandle` guard for the whole loop.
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
            let timer = TimerHandle(timer);
            let mut next_retry = Instant::now() + COMPOSITOR_RETRY_PERIOD;
            let mut next_deadline = Instant::now() + period;
            loop {
                if stop_requested(stop_event) {
                    return false;
                }
                if let Some(g) = gate {
                    if !g.is_active() {
                        if g.wait(stop_event) {
                            return false;
                        }
                        // Re-anchor on waking from idle: the deadline from the
                        // previous motion is stale and must not burst.
                        next_deadline = Instant::now() + period;
                        continue;
                    }
                }
                // Periodic compositor probe (only while motion is active). On
                // success the flush is this frame's pacing: tick if still active
                // and hand back to the compositor loop.
                if retry_compositor && Instant::now() >= next_retry {
                    if compositor_flush(fail_before) {
                        if stop_requested(stop_event) {
                            return false;
                        }
                        let still_active = gate.as_ref().is_none_or(|g| g.is_active());
                        if still_active {
                            on_tick();
                        }
                        return true;
                    }
                    next_retry = Instant::now() + COMPOSITOR_RETRY_PERIOD;
                }
                let now = Instant::now();
                next_deadline = deadline_before_arm(next_deadline, now, period);
                let due = relative_due_100ns(next_deadline.saturating_duration_since(now));
                // SAFETY: `due` is a relative 100 ns due time; no APC routine or
                // wake context is used. `timer.0` stays open for the whole loop.
                if unsafe { SetWaitableTimerEx(timer.0, &due, 0, None, None, None, 0) }.is_err() {
                    return false;
                }
                // Wait for either the timer or the stop event, so `stop()` wakes
                // us immediately instead of waiting out the period.
                // SAFETY: both handles are valid; slice has two elements.
                let wait =
                    unsafe { WaitForMultipleObjects(&[timer.0, stop_event], false, INFINITE) };
                if wait == WAIT_OBJECT_0 {
                    if stop_requested(stop_event) {
                        return false;
                    }
                    next_deadline = next_deadline_after_wake(next_deadline, Instant::now(), period);
                    on_tick();
                } else {
                    // Stop event signalled (WAIT_OBJECT_0 + 1) or wait failed.
                    return false;
                }
            }
        }
    }

    // Fallback: 1 ms multimedia timer resolution + Sleep. Stop latency is one
    // sleep slice (~1-2 ms plus scheduler granularity).
    let _period = TimePeriod::begin();
    let period = frame_period(hz);
    let mut next = Instant::now() + period;
    let mut next_retry = Instant::now() + COMPOSITOR_RETRY_PERIOD;
    loop {
        if let Some(g) = gate {
            if !g.is_active() {
                if g.wait(stop_event) {
                    return false;
                }
                continue;
            }
        }
        if retry_compositor && Instant::now() >= next_retry {
            if compositor_flush(fail_before) {
                if stop_requested(stop_event) {
                    return false;
                }
                let still_active = gate.as_ref().is_none_or(|g| g.is_active());
                if still_active {
                    on_tick();
                }
                return true;
            }
            next_retry = Instant::now() + COMPOSITOR_RETRY_PERIOD;
        }
        // Sleep in short slices until the next deadline, checking stop between
        // slices so `stop()` is prompt.
        loop {
            if stop_requested(stop_event) {
                return false;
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
    compositor_active: Arc<AtomicBool>,
    mut on_tick: F,
) {
    #[cfg(test)]
    if TEST_FORCE_THREAD_PANIC.swap(false, Ordering::SeqCst) {
        panic!("forced pacer thread panic (test)");
    }
    match mode {
        PacerMode::Timer => {
            let _ = timer_loop(hz, stop_event, &gate, &mut on_tick, false, None);
        }
        PacerMode::Compositor => {
            let fail_before = forced_failure_until();
            let period_ms = (1000 / hz).max(1);
            loop {
                compositor_active.store(true, Ordering::Relaxed);
                let mut errors = 0u32;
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
                    // SAFETY: `compositor_flush` calls `DwmFlush` (no args);
                    // it blocks until the next DWM composition or returns an
                    // error when composition is unavailable.
                    if compositor_flush(fail_before) {
                        errors = 0;
                    } else {
                        errors += 1;
                        if errors >= 2 {
                            // Compositor unavailable: pace with the timer and
                            // probe DWM every ~2 s while motion is active. On a
                            // successful probe the timer loop returns `true` and
                            // the outer loop resumes compositor pacing.
                            compositor_active.store(false, Ordering::Relaxed);
                            if timer_loop(hz, stop_event, &gate, &mut on_tick, true, fail_before) {
                                break;
                            }
                            return;
                        }
                        // Wait one period (interruptible by stop) before retrying
                        // so a broken compositor cannot busy-spin.
                        if stop_wait(stop_event, period_ms) {
                            return;
                        }
                        continue;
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
}

/// Spawn a pacing thread calling `on_tick` at the display cadence.
///
/// In `Compositor` mode the thread waits on `DwmFlush` and automatically falls
/// back to the high-resolution timer when the compositor is unavailable; while
/// motion is active it retries `DwmFlush` about every 2 s and returns to
/// compositor pacing on success. The returned [`Pacer`] stops and joins the
/// thread on `stop()`/drop.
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
    let gate = active.map(|active| Gate { active, wake });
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
    let events = Arc::new(PacerEvents {
        stop: raw_event,
        done: raw_done,
    });
    let thread_events = Arc::clone(&events);
    // Seed from the requested mode: a successful compositor spawn reports
    // "compositor active" immediately (even while idle-gated); the thread
    // flips it to false only when it actually enters timer fallback.
    let compositor_active = Arc::new(AtomicBool::new(mode == PacerMode::Compositor));
    let thread_compositor_active = Arc::clone(&compositor_active);
    let guard_compositor_active = Arc::clone(&compositor_active);
    // True while the thread is alive; cleared by `DoneGuard` on every exit
    // path (normal return, timer failure, or panic unwind) so `is_running()`
    // never reports a dead pacer thread.
    let running = Arc::new(AtomicBool::new(true));
    let thread_running = Arc::clone(&running);
    let join = match thread::Builder::new()
        .name("smoothscroll-pacer".to_owned())
        .spawn(move || {
            // `thread_events` owns the stop/done handles for this thread's
            // lifetime; its Arc is cloned into `DoneGuard` so the handles stay
            // valid until this thread has fully exited (even on a detached
            // stop where the Pacer handle dropped its own clone).
            let stop_event = thread_events.stop_handle();
            struct DoneGuard {
                events: Arc<PacerEvents>,
                running: Arc<AtomicBool>,
                compositor_active: Arc<AtomicBool>,
            }
            impl Drop for DoneGuard {
                fn drop(&mut self) {
                    // Clear liveness/compositor state *before* acknowledging
                    // done: `stop_pacer` waits on the done event, and observers
                    // (`is_running`/`is_compositor_active`) must not see stale
                    // state after the thread exits or unwinds from a panic.
                    self.running.store(false, Ordering::Release);
                    self.compositor_active.store(false, Ordering::Release);
                    // SAFETY: `events` keeps the done event valid until this
                    // guard (and its Arc) drops after the signal.
                    let _ = unsafe { SetEvent(self.events.done_handle()) };
                }
            }
            let _done = DoneGuard {
                events: thread_events,
                running: thread_running,
                compositor_active: guard_compositor_active,
            };
            pacer_thread(
                mode,
                hz,
                stop_event,
                gate,
                thread_compositor_active,
                on_tick,
            );
        }) {
        Ok(join) => join,
        Err(_) => {
            // SAFETY: both events were created above and are owned by `events`,
            // which is dropped here (closing both) since the thread never ran.
            drop(events);
            return dead_pacer();
        }
    };
    Pacer {
        events: Some(events),
        running,
        compositor_active,
        join: Some(join),
    }
}

fn dead_pacer() -> Pacer {
    Pacer {
        events: None,
        running: Arc::new(AtomicBool::new(false)),
        compositor_active: Arc::new(AtomicBool::new(false)),
        join: None,
    }
}

/// Signal the event, wait (bounded) for the thread to exit, join it and release
/// the shared event-handle owner. Idempotent.
///
/// If the thread does not exit within [`STOP_JOIN_TIMEOUT_MS`] (blocked in
/// `DwmFlush` because DWM stopped composing), the join handle is dropped (the
/// thread is detached) and this handle's `Arc<PacerEvents>` clone is dropped;
/// the detached thread's `DoneGuard` still holds a clone and closes the event
/// handles when the thread eventually exits, so they are never leaked and a
/// reused handle can never be observed by the blocked call. Shutdown and pacer
/// restarts therefore never hang on a stuck compositor call.
pub(crate) fn stop_pacer(pacer: &mut Pacer) {
    if let Some(join) = pacer.join.take() {
        let events = pacer.events.take();
        if let Some(events) = events {
            // SAFETY: the handle is valid while our Arc clone is held.
            let _ = unsafe { SetEvent(events.stop_handle()) };
            let exited = unsafe {
                WaitForSingleObject(events.done_handle(), STOP_JOIN_TIMEOUT_MS) == WAIT_OBJECT_0
            };
            if exited {
                // Join before dropping our Arc: the thread has finished (its
                // DoneGuard dropped its Arc) so this is the last owner and both
                // handles are closed here.
                let _ = join.join();
                drop(events);
            } else {
                // Detach. Dropping our Arc leaves the thread's DoneGuard as the
                // owner; it closes the handles when the blocked call returns.
                drop(join);
                drop(events);
            }
        } else {
            // No event owner but a join handle (defensive): bounded join.
            let deadline = Instant::now() + Duration::from_millis(STOP_JOIN_TIMEOUT_MS as u64);
            while !join.is_finished() && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(2));
            }
            if join.is_finished() {
                let _ = join.join();
            } else {
                drop(join);
            }
        }
    } else {
        // Defensive: no join handle but a live event owner (should not happen).
        drop(pacer.events.take());
    }
}

impl Drop for Pacer {
    fn drop(&mut self) {
        stop_pacer(self);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU32;

    /// P2-1: deadline helpers keep the cadence anchored to the previous
    /// deadline (so wake latency does not accumulate), resync instead of
    /// bursting when more than one period late, and never arm an already
    /// expired timer after a slow tick.
    #[test]
    fn timer_deadline_helpers_keep_cadence_and_resync_late_frames() {
        // Rounded frame periods (ns) at the refresh rates measured on Windows.
        assert_eq!(frame_period(60), Duration::from_nanos(16_666_667));
        assert_eq!(frame_period(120), Duration::from_nanos(8_333_333));
        assert_eq!(frame_period(160), Duration::from_nanos(6_250_000));
        assert_eq!(frame_period(240), Duration::from_nanos(4_166_667));
        // Degenerate inputs stay safe (caller clamps 0 to 60; helper floors at 1 Hz).
        assert_eq!(frame_period(1), Duration::from_secs(1));
        assert_eq!(frame_period(0), Duration::from_secs(1));

        // Relative 100 ns due times: round up, never 0 (0 is an absolute date).
        assert_eq!(relative_due_100ns(Duration::ZERO), -1);
        assert_eq!(relative_due_100ns(Duration::from_nanos(1)), -1);
        assert_eq!(relative_due_100ns(Duration::from_nanos(99)), -1);
        assert_eq!(relative_due_100ns(Duration::from_nanos(100)), -1);
        assert_eq!(relative_due_100ns(Duration::from_nanos(101)), -2);
        assert_eq!(relative_due_100ns(Duration::from_millis(1)), -10_000);
        assert_eq!(relative_due_100ns(Duration::from_secs(1)), -10_000_000);
        assert_eq!(relative_due_100ns(Duration::from_secs(u64::MAX)), -i64::MAX);

        // Next deadline after a wake: anchored to the old deadline unless the
        // wake is more than RESYNC_AFTER_PERIODS (2) periods late.
        let base = Instant::now();
        let period = Duration::from_millis(4);
        let deadline = base + Duration::from_millis(100);
        // Normal wake (1 ms late): keep the phase.
        assert_eq!(
            next_deadline_after_wake(deadline, base + Duration::from_millis(101), period),
            base + Duration::from_millis(104)
        );
        // Exactly one period late is still anchored (not a resync).
        assert_eq!(
            next_deadline_after_wake(deadline, base + Duration::from_millis(104), period),
            base + Duration::from_millis(104)
        );
        // Just past one period (and up to two periods) late stays anchored:
        // the pre-arm guard turns this into at most one immediate catch-up
        // tick instead of permanently dropping a frame.
        let anchored = base + Duration::from_millis(104);
        assert_eq!(
            next_deadline_after_wake(
                deadline,
                base + Duration::from_millis(104) + Duration::from_nanos(1),
                period
            ),
            anchored
        );
        assert_eq!(
            next_deadline_after_wake(deadline, base + Duration::from_millis(106), period),
            anchored
        );
        // Exactly two periods late is still anchored (pre-arm then skips the
        // missed phase because `now >= next + period`); more than two periods
        // late resyncs to `fired_at + period` instead of bursting.
        assert_eq!(
            next_deadline_after_wake(deadline, base + Duration::from_millis(108), period),
            anchored
        );
        assert_eq!(
            next_deadline_after_wake(
                deadline,
                base + Duration::from_millis(108) + Duration::from_nanos(1),
                period
            ),
            base + Duration::from_millis(112) + Duration::from_nanos(1)
        );
        // Virtual clock slightly before the deadline (timer fired early):
        // harmless, keeps the cadence anchored.
        assert_eq!(
            next_deadline_after_wake(deadline, base + Duration::from_millis(99), period),
            base + Duration::from_millis(104)
        );

        // Pre-arm resync: only move the deadline once it is at least a full
        // period past; earlier lateness is caught up (at most one frame).
        assert_eq!(
            deadline_before_arm(deadline, base + Duration::from_millis(99), period),
            deadline
        );
        assert_eq!(deadline_before_arm(deadline, deadline, period), deadline);
        assert_eq!(
            deadline_before_arm(
                deadline,
                deadline + period - Duration::from_nanos(1),
                period
            ),
            deadline
        );
        assert_eq!(
            deadline_before_arm(deadline, deadline + period, period),
            deadline + period + period
        );
        assert_eq!(
            deadline_before_arm(deadline, base + Duration::from_millis(110), period),
            base + Duration::from_millis(114)
        );
    }

    fn wait_until_not_running(pacer: &Pacer, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while pacer.is_running() && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(2));
        }
        !pacer.is_running()
    }

    /// F-06: a panicking callback (and any other panic unwinding the pacer
    /// thread) must clear liveness/compositor state instead of leaving
    /// `is_running()`/`is_compositor_active()` stale, and `stop()` must still
    /// return promptly (the thread has already exited).
    #[test]
    fn panic_clears_pacer_running_and_compositor_state() {
        // 1) The user callback panics on its first tick: the timer loop must
        //    unwind cleanly (TimerHandle/TimePeriod RAII), clear state, and
        //    `stop()` must join without waiting for the 2 s detach timeout.
        let ticks = Arc::new(AtomicU32::new(0));
        let ticks_cb = Arc::clone(&ticks);
        let pacer = spawn_pacer(PacerMode::Timer, 100, None, None, move || {
            if ticks_cb.fetch_add(1, Ordering::Relaxed) == 0 {
                panic!("test pacer callback panic");
            }
        });
        assert!(
            wait_until_not_running(&pacer, Duration::from_secs(3)),
            "pacer thread must exit and clear `is_running` after a callback panic"
        );
        assert!(
            ticks.load(Ordering::Relaxed) >= 1,
            "callback must have run before panicking"
        );
        assert!(
            !pacer.is_running(),
            "is_running() must be false for a dead pacer thread"
        );
        assert!(
            !pacer.is_compositor_active(),
            "is_compositor_active() must not stay stale after the thread panicked"
        );
        let t0 = Instant::now();
        pacer.stop();
        assert!(
            t0.elapsed() < Duration::from_secs(1),
            "stop() after a panicked pacer must join promptly, took {:?}",
            t0.elapsed()
        );

        // 2) A panic at pacer-thread entry in compositor mode (where
        //    `compositor_active` is seeded true at spawn) must clear both flags
        //    via DoneGuard. Deterministic even on a locked desktop where
        //    DwmFlush could otherwise block.
        TEST_FORCE_THREAD_PANIC.store(true, Ordering::SeqCst);
        let pacer = spawn_pacer(PacerMode::Compositor, 60, None, None, || {});
        assert!(
            wait_until_not_running(&pacer, Duration::from_secs(3)),
            "pacer thread panic must clear `is_running` and signal done"
        );
        assert!(
            !pacer.is_running(),
            "is_running() must be false after thread panic"
        );
        assert!(
            !pacer.is_compositor_active(),
            "seeded compositor_active must be cleared on panic unwind"
        );
        let t0 = Instant::now();
        pacer.stop();
        assert!(
            t0.elapsed() < Duration::from_secs(1),
            "stop() after thread panic must join promptly, took {:?}",
            t0.elapsed()
        );
    }
}
