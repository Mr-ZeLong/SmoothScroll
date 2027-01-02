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

/// Convert an engine output delta (wheel units, 120 per notch) into a signed
/// UIA scroll-percent delta. UIA vertical percent increases downward, while a
/// positive wheel delta scrolls up; horizontal percent increases to the right
/// like a positive horizontal wheel delta.
pub fn delta_percent(axis: Axis, delta_units: i32, notch_percent: f64) -> f64 {
    if !notch_percent.is_finite() || notch_percent <= 0.0 {
        return 0.0;
    }
    let pct = (delta_units as f64 / 120.0) * notch_percent;
    if !pct.is_finite() {
        return 0.0;
    }
    match axis {
        Axis::Vertical => -pct,
        Axis::Horizontal => pct,
    }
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
    use std::time::{Duration, Instant};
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
    /// A cached target is only reused within this idle window and while the
    /// cursor stays near the previous point. Switching Explorer tabs/folders
    /// or moving to another pane after a pause therefore re-resolves the
    /// element instead of acting on a stale one.
    const CACHE_TTL: Duration = Duration::from_millis(250);
    const CACHE_SLOP_PX: i32 = 96;

    struct AxisState {
        percent: f64,
        notch_percent: f64,
    }

    struct Target {
        pattern: IUIAutomationScrollPattern,
        vertical: Option<AxisState>,
        horizontal: Option<AxisState>,
        /// Screen rectangle of the scrollable element (physical pixels).
        rect: (i32, i32, i32, i32),
    }

    pub struct ShellScroll {
        automation: Option<IUIAutomation>,
        walker: Option<IUIAutomationTreeWalker>,
        init_failed: bool,
        target: Option<Target>,
        target_hwnd: isize,
        last_point: (i32, i32),
        last_job_at: Option<Instant>,
    }

    impl Default for ShellScroll {
        fn default() -> Self {
            Self::new()
        }
    }

    impl ShellScroll {
        pub fn new() -> Self {
            Self {
                automation: None,
                walker: None,
                init_failed: false,
                target: None,
                target_hwnd: 0,
                last_point: (0, 0),
                last_job_at: None,
            }
        }

        /// Prepare for a new wheel job. `enabled` is false for non-Explorer,
        /// zoom, or otherwise unsupported jobs; the cached target is dropped
        /// then so output falls back to normal wheel emission.
        pub fn begin_job(&mut self, enabled: bool, hwnd: isize, x: i32, y: i32) {
            if !enabled || hwnd == 0 {
                self.clear();
                return;
            }
            // Fast path: same top-level window and the cursor is still inside
            // the cached scrollable element. Avoids the UIA element/ancestor
            // walk and row-geometry probes on every physical notch (only two
            // cheap scroll-percent sync reads remain).
            let recently_used = self.last_job_at.is_some_and(|at| at.elapsed() <= CACHE_TTL);
            let near_previous = (x - self.last_point.0).abs() <= CACHE_SLOP_PX
                && (y - self.last_point.1).abs() <= CACHE_SLOP_PX;
            let cache_hit = recently_used
                && near_previous
                && self.target_hwnd == hwnd
                && self
                    .target
                    .as_ref()
                    .is_some_and(|target| point_in_rect(target.rect, x, y));
            if cache_hit {
                let synced = self
                    .target
                    .as_mut()
                    .is_some_and(|target| unsafe { target.sync_percent() });
                if synced {
                    self.last_point = (x, y);
                    self.last_job_at = Some(Instant::now());
                    return;
                }
                self.clear();
            }
            if !self.ensure_uia() {
                self.clear();
                return;
            }
            let Some(automation) = self.automation.as_ref() else {
                self.clear();
                return;
            };
            let Some(walker) = self.walker.as_ref() else {
                self.clear();
                return;
            };
            // SAFETY: all COM objects live on this engine thread; UIA methods
            // only read/write the provider state for the current cursor point.
            let resolved = unsafe { resolve_pattern(automation, walker, x, y) };
            let Some((element, pattern)) = resolved else {
                self.clear();
                return;
            };
            let target = unsafe { Target::new(element, pattern, walker, lines_setting()) };
            match target {
                Some(target) => {
                    self.target = Some(target);
                    self.target_hwnd = hwnd;
                    self.last_point = (x, y);
                    self.last_job_at = Some(Instant::now());
                }
                None => self.clear(),
            }
        }

        fn clear(&mut self) {
            self.target = None;
            self.target_hwnd = 0;
            self.last_job_at = None;
        }

        /// Apply one engine output delta through UIA. Returns true when consumed;
        /// false tells the caller to emit it as a normal wheel event instead.
        pub fn apply(&mut self, axis: Axis, delta: i32) -> bool {
            let Some(target) = self.target.as_mut() else {
                return false;
            };
            let state = match axis {
                Axis::Vertical => target.vertical.as_mut(),
                Axis::Horizontal => target.horizontal.as_mut(),
            };
            let Some(state) = state else {
                return false;
            };
            let Some(next) = next_percent(
                state.percent,
                delta_percent(axis, delta, state.notch_percent),
            ) else {
                // At the boundary or a zero delta: the output is consumed
                // without touching the window (never fall back to wheel at a
                // boundary, which would replay the original jump).
                return true;
            };
            let (h, v) = match axis {
                Axis::Vertical => (UIA_ScrollPatternNoScroll, next),
                Axis::Horizontal => (next, UIA_ScrollPatternNoScroll),
            };
            // SAFETY: `pattern` is a live UIA pattern for this element.
            let result = unsafe { target.pattern.SetScrollPercent(h, v) };
            if result.is_err() {
                // Stale/closed element: drop the target and let the caller
                // fall back to wheel emission.
                self.clear();
                return false;
            }
            state.percent = next;
            true
        }

        fn ensure_uia(&mut self) -> bool {
            if self.automation.is_some() && self.walker.is_some() {
                return true;
            }
            if self.init_failed {
                return false;
            }
            // SAFETY: COM is initialized once on the engine worker thread; an
            // already-initialized apartment returns S_FALSE / RPC_E_CHANGED_MODE
            // and can still use UIA.
            let automation: windows::core::Result<IUIAutomation> = unsafe {
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
                CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
            };
            match automation.and_then(|automation| {
                // SAFETY: plain interface method on a live UIA object.
                let walker = unsafe { automation.ControlViewWalker()? };
                Ok((automation, walker))
            }) {
                Ok((automation, walker)) => {
                    self.automation = Some(automation);
                    self.walker = Some(walker);
                    true
                }
                Err(_) => {
                    self.init_failed = true;
                    false
                }
            }
        }
    }

    impl Target {
        unsafe fn new(
            element: IUIAutomationElement,
            pattern: IUIAutomationScrollPattern,
            walker: &IUIAutomationTreeWalker,
            lines: f64,
        ) -> Option<Self> {
            let bounds = element.CurrentBoundingRectangle().ok()?;
            let rect = (bounds.left, bounds.top, bounds.right, bounds.bottom);
            let width = (bounds.right - bounds.left) as f64;
            let height = (bounds.bottom - bounds.top) as f64;
            let geometry = row_geometry(walker, &element);
            let vertical = axis_state(&pattern, Axis::Vertical, lines, geometry, height);
            let horizontal = axis_state(&pattern, Axis::Horizontal, lines, None, width);
            if vertical.is_none() && horizontal.is_none() {
                return None;
            }
            Some(Self {
                pattern,
                vertical,
                horizontal,
                rect,
            })
        }

        /// Re-read the current scroll position before a new wheel job so an
        /// intervening keyboard/scrollbar move does not desynchronise the
        /// cached percent. Returns false when the element is no longer valid.
        unsafe fn sync_percent(&mut self) -> bool {
            if let Some(vertical) = self.vertical.as_mut() {
                match self.pattern.CurrentVerticalScrollPercent() {
                    Ok(p) if p.is_finite() && (0.0..=100.0).contains(&p) => vertical.percent = p,
                    _ => return false,
                }
            }
            if let Some(horizontal) = self.horizontal.as_mut() {
                match self.pattern.CurrentHorizontalScrollPercent() {
                    Ok(p) if p.is_finite() && (0.0..=100.0).contains(&p) => horizontal.percent = p,
                    _ => return false,
                }
            }
            true
        }
    }

    fn point_in_rect(rect: (i32, i32, i32, i32), x: i32, y: i32) -> bool {
        x >= rect.0 && x <= rect.2 && y >= rect.1 && y <= rect.3
    }

    unsafe fn axis_state(
        pattern: &IUIAutomationScrollPattern,
        axis: Axis,
        lines: f64,
        geometry: Option<(f64, bool)>,
        viewport_px: f64,
    ) -> Option<AxisState> {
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
        if notch <= 0.0 {
            return None;
        }
        Some(AxisState {
            percent,
            notch_percent: notch,
        })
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
