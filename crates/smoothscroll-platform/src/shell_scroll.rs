//! Explorer / shell smooth scrolling through UI Automation.
//!
//! File Explorer's classic folder views accumulate wheel input until a whole
//! `WHEEL_DELTA` (120 units) is reached and then move in one step. Feeding the
//! engine's eased sub-notch pulses through `SendInput` therefore still looks
//! like a series of jumps (and delays the jump until enough pulses arrive).
//!
//! For `explorer.exe` targets the engine output is instead applied directly to
//! the UI Automation `ScrollPattern` under the cursor via `SetScrollPercent`.
//! That supports arbitrary percentages, so the same eased travel becomes a
//! quiet pixel-level glide. When no scrollable pattern is available (desktop,
//! taskbar, a non-scrollable pane, or UIA is unavailable) the caller falls back
//! to the normal wheel emission path.

use smoothscroll_core::routing::Axis;

/// Process whose classic shell views need the UIA ScrollPattern path.
pub fn is_shell_scroll_process(process_name: &str) -> bool {
    process_name.eq_ignore_ascii_case("explorer.exe")
}

/// Effective line count for `lines_setting` from `SPI_GETWHEELSCROLLLINES`.
/// Returns `0.0` when wheel scrolling is disabled and infinity for the
/// "one screen at a time" sentinel (`WHEEL_PAGESCROLL` / unusually large
/// values), which [`notch_percent`] maps to one full page.
pub fn effective_lines(lines_setting: u32) -> f64 {
    if lines_setting == 0 {
        0.0
    } else if lines_setting == u32::MAX || lines_setting > 1_000 {
        f64::INFINITY
    } else {
        lines_setting as f64
    }
}

/// Percent of total content scrolled by one native wheel notch.
///
/// `view_size_pct` is the UIA `VerticalViewSize`/`HorizontalViewSize` (the
/// viewport as a percentage of the scrollable content). When row geometry is
/// available (`row_pitch_px` / `viewport_px`), it is used; otherwise Windows
/// scroll pages contain roughly 20 lines, which gives the fallback
/// `view_size * lines / 20`. `lines` may be infinite for a page-sized notch.
pub fn notch_percent(
    view_size_pct: f64,
    lines: f64,
    row_pitch_px: Option<(f64, bool)>,
    viewport_px: f64,
) -> f64 {
    if !view_size_pct.is_finite() || view_size_pct <= 0.0 {
        return 0.0;
    }
    let view = view_size_pct.clamp(0.0, 100.0);
    // `multi_column` rows (icon/tile views) scroll one row per notch;
    // single-column rows scroll the configured number of lines.
    let Some((row_px, multi_column)) = row_pitch_px else {
        if lines == 0.0 {
            return 0.0;
        }
        if !lines.is_finite() {
            return view;
        }
        return (view * lines / 20.0).clamp(0.0, 100.0);
    };
    if !row_px.is_finite() || row_px <= 0.0 || !viewport_px.is_finite() || viewport_px <= 0.0 {
        if lines == 0.0 {
            return 0.0;
        }
        if !lines.is_finite() {
            return view;
        }
        return (view * lines / 20.0).clamp(0.0, 100.0);
    }
    let rows = if multi_column {
        1.0
    } else if lines == 0.0 {
        return 0.0;
    } else if !lines.is_finite() {
        // Page-mode: one viewport worth of rows.
        viewport_px / row_px
    } else {
        lines
    };
    (view * row_px * rows / viewport_px).clamp(0.0, 100.0)
}

/// Convert engine output units (wheel units, 120 per notch) into a signed UIA
/// scroll-percent delta. UIA vertical percent increases downward, while a
/// positive wheel delta scrolls up; horizontal percent increases to the right
/// like a positive horizontal wheel delta.
pub fn delta_percent_units(axis: Axis, delta_units: f64, notch_percent: f64) -> f64 {
    if !notch_percent.is_finite() || notch_percent <= 0.0 || !delta_units.is_finite() {
        return 0.0;
    }
    let pct = (delta_units / 120.0) * notch_percent;
    if !pct.is_finite() {
        return 0.0;
    }
    match axis {
        Axis::Vertical => -pct,
        Axis::Horizontal => pct,
    }
}

/// Integer convenience wrapper around [`delta_percent_units`] (tests).
#[cfg(test)]
pub fn delta_percent(axis: Axis, delta_units: i32, notch_percent: f64) -> f64 {
    delta_percent_units(axis, delta_units as f64, notch_percent)
}

/// Next clamped UIA scroll percent, or `None` when the output adds no motion
/// (already at the bound or degenerate input).
pub fn next_percent(current: f64, delta: f64) -> Option<f64> {
    if !current.is_finite() || !delta.is_finite() || delta == 0.0 {
        return None;
    }
    let next = (current + delta).clamp(0.0, 100.0);
    if (next - current).abs() < f64::EPSILON {
        None
    } else {
        Some(next)
    }
}

#[cfg(windows)]
mod imp {
    use super::*;
    use std::sync::{Arc, Condvar, Mutex};
    use std::thread::{self, JoinHandle};
    use windows::Win32::Foundation::POINT;
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
    };
    use windows::Win32::UI::Accessibility::{
        CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationScrollPattern,
        IUIAutomationTreeWalker, UIA_ListItemControlTypeId, UIA_ScrollPatternId,
        UIA_ScrollPatternNoScroll,
    };
    use windows::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_GETWHEELSCROLLLINES};

    /// Maximum ancestors walked from the element under the cursor to find a
    /// scrollable `ScrollPattern` (list item -> list view -> pane -> window).
    const MAX_ANCESTORS: usize = 12;
    /// Maximum siblings inspected to determine the row pitch of a grid/list.
    const MAX_SIBLINGS: usize = 64;

    #[derive(Clone, Copy, Debug)]
    struct Selection {
        hwnd: isize,
        x: i32,
        y: i32,
    }

    /// Pending work for the dedicated shell-scroll worker. Engine output units
    /// are accumulated (not queued) so a slow UIA call can never build a
    /// backlog or block the 160 Hz engine: the worker always applies the newest
    /// cumulative travel to the live scroll percent.
    #[derive(Default)]
    struct Pending {
        vertical_units: f64,
        horizontal_units: f64,
        selection: Option<Selection>,
        stop: bool,
    }

    type Shared = Arc<(Mutex<Pending>, Condvar)>;

    pub struct ShellScroll {
        shared: Option<Shared>,
        join: Option<JoinHandle<()>>,
        active: bool,
        failed: bool,
    }

    impl Default for ShellScroll {
        fn default() -> Self {
            Self::new()
        }
    }

    impl ShellScroll {
        pub fn new() -> Self {
            Self {
                shared: None,
                join: None,
                active: false,
                failed: false,
            }
        }

        /// Prepare for a new wheel job. `enabled` is false for non-Explorer,
        /// zoom, or otherwise unsupported jobs. All UIA work (target cache
        /// check, resolution, `SetScrollPercent`) happens asynchronously on the
        /// dedicated worker thread.
        pub fn begin_job(&mut self, enabled: bool, hwnd: isize, x: i32, y: i32) {
            self.active = false;
            if !enabled || hwnd == 0 || self.failed || !self.ensure_worker() {
                if enabled {
                    self.failed = true;
                }
                return;
            }
            let Some(shared) = self.shared.as_ref() else {
                return;
            };
            {
                let (lock, cv) = &**shared;
                let mut pending = lock.lock().unwrap_or_else(|p| p.into_inner());
                pending.selection = Some(Selection { hwnd, x, y });
                cv.notify_one();
            }
            self.active = true;
        }

        /// Queue one engine output delta for the UIA worker. Returns true when
        /// the shell worker owns this job; unsupported panes fall back to
        /// `SendInput` wheel emission inside the worker.
        pub fn apply(&mut self, axis: Axis, delta: i32) -> bool {
            if !self.active {
                return false;
            }
            let Some(shared) = self.shared.as_ref() else {
                return false;
            };
            {
                let (lock, cv) = &**shared;
                let mut pending = lock.lock().unwrap_or_else(|p| p.into_inner());
                match axis {
                    Axis::Vertical => pending.vertical_units += delta as f64,
                    Axis::Horizontal => pending.horizontal_units += delta as f64,
                }
                cv.notify_one();
            }
            true
        }

        fn ensure_worker(&mut self) -> bool {
            if self.shared.is_some() {
                return true;
            }
            let shared: Shared = Arc::new((Mutex::new(Pending::default()), Condvar::new()));
            let worker_shared = shared.clone();
            match thread::Builder::new()
                .name("smoothscroll-shell-scroll".to_owned())
                .spawn(move || worker_loop(worker_shared))
            {
                Ok(join) => {
                    self.shared = Some(shared);
                    self.join = Some(join);
                    true
                }
                Err(_) => false,
            }
        }
    }

    impl Drop for ShellScroll {
        fn drop(&mut self) {
            if let Some(shared) = self.shared.as_ref() {
                let (lock, cv) = &**shared;
                {
                    let mut pending = lock.lock().unwrap_or_else(|p| p.into_inner());
                    pending.stop = true;
                    pending.vertical_units = 0.0;
                    pending.horizontal_units = 0.0;
                }
                cv.notify_all();
            }
            // Detach instead of joining: a stuck UIA provider call must never
            // hang engine-worker shutdown/restart. The worker exits after the
            // current call returns and sees `stop`.
            self.join.take();
        }
    }

    fn worker_loop(shared: Shared) {
        // SAFETY: dedicated worker thread initializes its own COM apartment.
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let mut session = WorkerSession::new();
        let (lock, cv) = &*shared;
        loop {
            let (vertical_units, horizontal_units, selection, stop) = {
                let mut pending = lock.lock().unwrap_or_else(|p| p.into_inner());
                while pending.vertical_units == 0.0
                    && pending.horizontal_units == 0.0
                    && pending.selection.is_none()
                    && !pending.stop
                {
                    pending = cv.wait(pending).unwrap_or_else(|p| p.into_inner());
                }
                if pending.stop {
                    (0.0, 0.0, None, true)
                } else {
                    let vertical_units = std::mem::take(&mut pending.vertical_units);
                    let horizontal_units = std::mem::take(&mut pending.horizontal_units);
                    let selection = pending.selection.take();
                    (vertical_units, horizontal_units, selection, false)
                }
            };
            if stop {
                break;
            }
            if let Some(selection) = selection {
                if let Some(session) = session.as_mut() {
                    session.select_target(selection);
                }
            }
            if vertical_units != 0.0 || horizontal_units != 0.0 {
                if let Some(session) = session.as_mut() {
                    session.apply(vertical_units, horizontal_units);
                }
            }
        }
    }

    struct Target {
        element: IUIAutomationElement,
        pattern: IUIAutomationScrollPattern,
        hwnd: isize,
        rect: (i32, i32, i32, i32),
        vertical: Option<f64>,
        horizontal: Option<f64>,
    }

    struct WorkerSession {
        automation: IUIAutomation,
        walker: IUIAutomationTreeWalker,
        target: Option<Target>,
        last_selection: Option<Selection>,
        /// The last selection resolved to no scrollable pattern; fall back to
        /// SendInput wheel emission until a new selection arrives.
        unsupported: bool,
    }

    impl WorkerSession {
        fn new() -> Option<Self> {
            // SAFETY: called on the worker thread after COM initialization.
            let automation: IUIAutomation =
                unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER).ok()? };
            let walker = unsafe { automation.ControlViewWalker().ok()? };
            Some(Self {
                automation,
                walker,
                target: None,
                last_selection: None,
                unsupported: false,
            })
        }

        fn select_target(&mut self, selection: Selection) {
            self.last_selection = Some(selection);
            if self.target.as_ref().is_some_and(|target| {
                target.hwnd == selection.hwnd
                    && point_in_rect(target.rect, selection.x, selection.y)
            }) {
                return;
            }
            self.unsupported = !self.resolve_at(selection);
        }

        fn resolve_at(&mut self, selection: Selection) -> bool {
            let lines = lines_setting();
            // SAFETY: UIA calls on the worker-owned COM apartment.
            let resolved = unsafe {
                resolve_pattern(&self.automation, &self.walker, selection.x, selection.y)
            };
            let Some((element, pattern)) = resolved else {
                self.target = None;
                return false;
            };
            let Ok(bounds) = (unsafe { element.CurrentBoundingRectangle() }) else {
                self.target = None;
                return false;
            };
            let rect = (bounds.left, bounds.top, bounds.right, bounds.bottom);
            let width = (bounds.right - bounds.left) as f64;
            let height = (bounds.bottom - bounds.top) as f64;
            let geometry = unsafe { row_geometry(&self.walker, &element) };
            let vertical = unsafe { axis_notch(&pattern, Axis::Vertical, lines, geometry, height) };
            let horizontal = unsafe { axis_notch(&pattern, Axis::Horizontal, lines, None, width) };
            if vertical.is_none() && horizontal.is_none() {
                self.target = None;
                return false;
            }
            self.target = Some(Target {
                element,
                pattern,
                hwnd: selection.hwnd,
                rect,
                vertical,
                horizontal,
            });
            true
        }

        fn apply(&mut self, vertical_units: f64, horizontal_units: f64) {
            if self.unsupported {
                fallback_wheel(vertical_units, horizontal_units);
                return;
            }
            for attempt in 0..2 {
                let Some(target) = self.target.as_ref() else {
                    // No cached target: a freshly resolved selection that has
                    // no scrollable pattern falls back to wheel emission once.
                    // A previously valid target that failed is only re-resolved
                    // and dropped if still unavailable, so stale-target errors
                    // never emit wheel input into another pane.
                    if attempt == 0 {
                        let resolved = self
                            .last_selection
                            .is_some_and(|selection| self.resolve_at(selection));
                        if resolved {
                            continue;
                        }
                        self.unsupported = true;
                        fallback_wheel(vertical_units, horizontal_units);
                    }
                    return;
                };
                // A hidden Explorer tab can leave the old element alive but
                // offscreen; re-resolve at the last cursor point in that case.
                let visible = unsafe { target.element.CurrentIsOffscreen() }
                    .map(|offscreen| !offscreen.as_bool())
                    .unwrap_or(false);
                if !visible {
                    self.target = None;
                    if attempt == 0 {
                        let resolved = self
                            .last_selection
                            .is_some_and(|selection| self.resolve_at(selection));
                        if resolved {
                            continue;
                        }
                        self.unsupported = true;
                        fallback_wheel(vertical_units, horizontal_units);
                    }
                    return;
                }
                let mut v_target = None;
                let mut h_target = None;
                let mut v_fallback = 0.0;
                let mut h_fallback = 0.0;
                if vertical_units != 0.0 {
                    if let Some(notch) = target.vertical {
                        if let Ok(current) =
                            unsafe { target.pattern.CurrentVerticalScrollPercent() }
                        {
                            v_target = next_percent(
                                current,
                                delta_percent_units(Axis::Vertical, vertical_units, notch),
                            );
                        }
                    } else {
                        v_fallback = vertical_units;
                    }
                }
                if horizontal_units != 0.0 {
                    if let Some(notch) = target.horizontal {
                        if let Ok(current) =
                            unsafe { target.pattern.CurrentHorizontalScrollPercent() }
                        {
                            h_target = next_percent(
                                current,
                                delta_percent_units(Axis::Horizontal, horizontal_units, notch),
                            );
                        }
                    } else {
                        h_fallback = horizontal_units;
                    }
                }
                if v_fallback != 0.0 || h_fallback != 0.0 {
                    fallback_wheel(v_fallback, h_fallback);
                }
                if v_target.is_none() && h_target.is_none() {
                    return;
                }
                let h = h_target.unwrap_or(UIA_ScrollPatternNoScroll);
                let v = v_target.unwrap_or(UIA_ScrollPatternNoScroll);
                // SAFETY: `pattern` belongs to the live target element.
                let res = unsafe { target.pattern.SetScrollPercent(h, v) };
                if res.is_ok() {
                    return;
                }
                self.target = None;
            }
        }
    }

    fn fallback_wheel(vertical_units: f64, horizontal_units: f64) {
        if vertical_units != 0.0 {
            let delta = vertical_units
                .round()
                .clamp(i32::MIN as f64, i32::MAX as f64) as i32;
            if delta != 0 {
                let _ = crate::emit_wheel(Axis::Vertical, delta);
            }
        }
        if horizontal_units != 0.0 {
            let delta = horizontal_units
                .round()
                .clamp(i32::MIN as f64, i32::MAX as f64) as i32;
            if delta != 0 {
                let _ = crate::emit_wheel(Axis::Horizontal, delta);
            }
        }
    }

    fn point_in_rect(rect: (i32, i32, i32, i32), x: i32, y: i32) -> bool {
        x >= rect.0 && x <= rect.2 && y >= rect.1 && y <= rect.3
    }

    unsafe fn axis_notch(
        pattern: &IUIAutomationScrollPattern,
        axis: Axis,
        lines: f64,
        geometry: Option<(f64, bool)>,
        viewport_px: f64,
    ) -> Option<f64> {
        let (scrollable, percent, view_size) = match axis {
            Axis::Vertical => (
                pattern.CurrentVerticallyScrollable().ok()?.as_bool(),
                pattern.CurrentVerticalScrollPercent().ok()?,
                pattern.CurrentVerticalViewSize().ok()?,
            ),
            Axis::Horizontal => (
                pattern.CurrentHorizontallyScrollable().ok()?.as_bool(),
                pattern.CurrentHorizontalScrollPercent().ok()?,
                pattern.CurrentHorizontalViewSize().ok()?,
            ),
        };
        if !scrollable || !percent.is_finite() || percent < 0.0 || !view_size.is_finite() {
            return None;
        }
        let notch = notch_percent(view_size, lines, geometry, viewport_px);
        if notch > 0.0 {
            Some(notch)
        } else {
            None
        }
    }

    fn lines_setting() -> f64 {
        let mut lines: u32 = 0;
        // SAFETY: writes one u32 through the documented SPI pvParam.
        let ok = unsafe {
            SystemParametersInfoW(
                SPI_GETWHEELSCROLLLINES,
                0,
                Some(&mut lines as *mut u32 as *mut core::ffi::c_void),
                Default::default(),
            )
        }
        .is_ok();
        if ok {
            effective_lines(lines)
        } else {
            3.0
        }
    }

    unsafe fn resolve_pattern(
        automation: &IUIAutomation,
        walker: &IUIAutomationTreeWalker,
        x: i32,
        y: i32,
    ) -> Option<(IUIAutomationElement, IUIAutomationScrollPattern)> {
        let mut element = automation.ElementFromPoint(POINT { x, y }).ok()?;
        for _ in 0..MAX_ANCESTORS {
            if let Ok(pattern) =
                element.GetCurrentPatternAs::<IUIAutomationScrollPattern>(UIA_ScrollPatternId)
            {
                let scrollable = pattern
                    .CurrentVerticallyScrollable()
                    .ok()
                    .map(|b| b.as_bool())
                    .unwrap_or(false)
                    || pattern
                        .CurrentHorizontallyScrollable()
                        .ok()
                        .map(|b| b.as_bool())
                        .unwrap_or(false);
                if scrollable {
                    return Some((element, pattern));
                }
            }
            element = walker.GetParentElement(&element).ok()?;
        }
        None
    }

    /// Vertical row pitch in physical pixels and whether the children are laid
    /// out in multiple columns (icons/tiles). UIA returns viewport-relative
    /// rectangles; walking a few siblings avoids a full item enumeration.
    /// Non-item children (scrollbars, headers) are skipped.
    unsafe fn row_geometry(
        walker: &IUIAutomationTreeWalker,
        element: &IUIAutomationElement,
    ) -> Option<(f64, bool)> {
        let first = first_list_item(walker, element)?;
        let first_rect = first.CurrentBoundingRectangle().ok()?;
        let height = (first_rect.bottom - first_rect.top) as f64;
        let mut multi_column = false;
        let mut sibling = walker.GetNextSiblingElement(&first).ok();
        let mut examined = 0usize;
        while let Some(current) = sibling {
            if examined >= MAX_SIBLINGS {
                break;
            }
            examined += 1;
            if is_list_item(&current) {
                if let Ok(rect) = current.CurrentBoundingRectangle() {
                    if rect.top == first_rect.top && rect.left != first_rect.left {
                        multi_column = true;
                    }
                    let dy = (rect.top - first_rect.top).unsigned_abs() as f64;
                    if dy > 1.0 {
                        return Some((dy, multi_column));
                    }
                }
            }
            sibling = walker.GetNextSiblingElement(&current).ok();
        }
        if height > 1.0 {
            Some((height, multi_column))
        } else {
            None
        }
    }

    unsafe fn is_list_item(element: &IUIAutomationElement) -> bool {
        element
            .CurrentControlType()
            .is_ok_and(|kind| kind == UIA_ListItemControlTypeId)
    }

    unsafe fn first_list_item(
        walker: &IUIAutomationTreeWalker,
        element: &IUIAutomationElement,
    ) -> Option<IUIAutomationElement> {
        let mut current = walker.GetFirstChildElement(element).ok()?;
        for _ in 0..MAX_SIBLINGS {
            if is_list_item(&current) {
                return Some(current);
            }
            current = walker.GetNextSiblingElement(&current).ok()?;
        }
        None
    }
}

#[cfg(windows)]
pub use imp::ShellScroll;

/// No-op stand-in for non-Windows builds (host tests / core compilation).
#[cfg(not(windows))]
#[derive(Default)]
pub struct ShellScroll;

#[cfg(not(windows))]
impl ShellScroll {
    pub fn new() -> Self {
        Self
    }

    pub fn begin_job(&mut self, _enabled: bool, _hwnd: isize, _x: i32, _y: i32) {}

    pub fn apply(&mut self, _axis: Axis, _delta: i32) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_process_match_is_case_insensitive() {
        assert!(is_shell_scroll_process("explorer.exe"));
        assert!(is_shell_scroll_process("EXPLORER.EXE"));
        assert!(!is_shell_scroll_process("chrome.exe"));
        assert!(!is_shell_scroll_process(""));
    }

    #[test]
    fn effective_lines_maps_zero_and_page_sentinel() {
        assert_eq!(effective_lines(0), 0.0);
        assert_eq!(effective_lines(3), 3.0);
        assert!(effective_lines(u32::MAX).is_infinite());
        assert!(effective_lines(10_000).is_infinite());
    }

    #[test]
    fn notch_percent_prefers_row_geometry_and_falls_back_to_page_heuristic() {
        // Details view: 6 lines * 51 px row / 988 px viewport * 4.49% view.
        let row = notch_percent(4.49, 6.0, Some((51.0, false)), 988.0);
        assert!((row - 1.39).abs() < 0.02, "row notch percent = {row}");
        // Icons view: multi-column rows scroll one row per notch.
        let grid = notch_percent(4.49, 6.0, Some((80.0, true)), 988.0);
        assert!((grid - 4.49 * 80.0 / 988.0).abs() < 1e-9, "grid = {grid}");
        // No geometry: ~20 lines per page.
        let fallback = notch_percent(4.49, 6.0, None, 988.0);
        assert!((fallback - 1.347).abs() < 0.01, "fallback = {fallback}");
        // Page-sized notch.
        assert!((notch_percent(4.49, f64::INFINITY, None, 988.0) - 4.49).abs() < 1e-9);
        // Disabled wheel lines or degenerate view size scroll nothing.
        assert_eq!(notch_percent(4.49, 0.0, None, 988.0), 0.0);
        assert_eq!(notch_percent(0.0, 3.0, None, 988.0), 0.0);
    }

    #[test]
    fn delta_percent_maps_signs_and_converts_units() {
        // Wheel up (positive delta) decreases vertical percent; wheel down
        // (negative) increases it.
        assert!((delta_percent(Axis::Vertical, 120, 1.5) + 1.5).abs() < 1e-12);
        assert!((delta_percent(Axis::Vertical, -144, 1.5) - 1.8).abs() < 1e-12);
        assert!((delta_percent(Axis::Horizontal, 120, 1.5) - 1.5).abs() < 1e-12);
        assert!((delta_percent(Axis::Horizontal, -120, 1.5) + 1.5).abs() < 1e-12);
        assert_eq!(delta_percent(Axis::Vertical, 120, 0.0), 0.0);
        assert_eq!(delta_percent(Axis::Vertical, 120, f64::NAN), 0.0);
        assert!((delta_percent_units(Axis::Vertical, -72.0, 1.5) - 0.9).abs() < 1e-12);
        assert_eq!(delta_percent_units(Axis::Vertical, f64::NAN, 1.5), 0.0);
    }

    #[test]
    fn next_percent_clamps_and_skips_noops() {
        assert_eq!(next_percent(50.0, 5.0), Some(55.0));
        assert_eq!(next_percent(99.0, 5.0), Some(100.0));
        assert_eq!(next_percent(0.0, -5.0), None);
        assert_eq!(next_percent(100.0, 5.0), None);
        assert_eq!(next_percent(50.0, 0.0), None);
        assert_eq!(next_percent(f64::NAN, 1.0), None);
        assert_eq!(next_percent(50.0, f64::INFINITY), None);
    }
}
