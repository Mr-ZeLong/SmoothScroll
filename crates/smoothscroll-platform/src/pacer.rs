//! Frame pacer thread: compositor (`DwmFlush`) or high-resolution waitable
//! timer pacing, calling the closure once per display refresh.
//!
//! `stop()` signals a manual-reset event and joins, so it returns within one
//! frame in compositor mode (DwmFlush latency, ~1-17 ms on a live desktop) and
//! within a couple of milliseconds in timer mode. If `DwmFlush` fails (DWM
//! composition disabled/unavailable, e.g. some VMs/RDP sessions), the
//! compositor mode falls back to the high-resolution waitable timer
//! automatically. If the high-resolution timer cannot be created (pre-Windows
//! 10 1803), a `timeBeginPeriod(1)` + `Sleep` loop is used.

use std::ffi::c_void;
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

fn timer_loop<F: FnMut()>(hz: u32, stop_event: HANDLE, on_tick: &mut F) {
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

fn pacer_thread<F: FnMut()>(mode: PacerMode, hz: u32, stop_event: HANDLE, mut on_tick: F) {
    match mode {
        PacerMode::Timer => timer_loop(hz, stop_event, &mut on_tick),
        PacerMode::Compositor => {
            let mut errors = 0u32;
            let period_ms = (1000 / hz).max(1);
            loop {
                if stop_requested(stop_event) {
                    return;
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
                            timer_loop(hz, stop_event, &mut on_tick);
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
pub fn spawn_pacer<F>(mode: PacerMode, refresh_hz: u32, on_tick: F) -> Pacer
where
    F: FnMut() + Send + 'static,
{
    let hz = clamp_hz(refresh_hz);
    // SAFETY: unnamed manual-reset, initially non-signalled event; closed in
    // stop_pacer or on spawn failure.
    let event = match unsafe { CreateEventW(None, true, false, PCWSTR::null()) } {
        Ok(h) if !h.0.is_null() => h,
        _ => {
            return Pacer {
                stop_event: 0,
                join: None,
            }
        }
    };
    let raw_event = event.0 as isize;
    let join = match thread::Builder::new()
        .name("smoothscroll-pacer".to_owned())
        .spawn(move || {
            // SAFETY: `raw_event` is the handle created above; it stays open
            // until the parent joins this thread and closes it afterwards.
            let stop_event = HANDLE(raw_event as *mut c_void);
            pacer_thread(mode, hz, stop_event, on_tick);
        }) {
        Ok(join) => join,
        Err(_) => {
            // SAFETY: event was created above and is no longer needed.
            unsafe {
                let _ = CloseHandle(event);
            }
            return Pacer {
                stop_event: 0,
                join: None,
            };
        }
    };
    Pacer {
        stop_event: raw_event,
        join: Some(join),
    }
}

/// Signal the event, join the thread and close the event. Idempotent.
pub(crate) fn stop_pacer(pacer: &mut Pacer) {
    if let Some(join) = pacer.join.take() {
        let raw = pacer.stop_event;
        if raw != 0 {
            // SAFETY: handle was created in spawn_pacer and not yet closed.
            let _ = unsafe { SetEvent(HANDLE(raw as *mut c_void)) };
        }
        let _ = join.join();
        if raw != 0 {
            // SAFETY: thread has exited; close the event handle exactly once.
            let _ = unsafe { CloseHandle(HANDLE(raw as *mut c_void)) };
        }
        pacer.stop_event = 0;
    } else if pacer.stop_event != 0 {
        // Defensive: no join handle but a live event (should not happen).
        // SAFETY: close the event handle exactly once.
        let _ = unsafe { CloseHandle(HANDLE(pacer.stop_event as *mut c_void)) };
        pacer.stop_event = 0;
    }
}

impl Drop for Pacer {
    fn drop(&mut self) {
        stop_pacer(self);
    }
}
