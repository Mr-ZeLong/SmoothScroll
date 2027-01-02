//! Pure UI logic extracted from the immediate-mode views: tray placement,
//! theme resolution, hotkey key names, the on-demand UI-child sync state
//! machine, and the in-UI A/B motion demo simulation.
//!
//! Nothing here owns a window handle or `SmoothApp` state, so the behavior is
//! unit-tested deterministically on the cross-built Windows test binary.

use eframe::egui::{self, Key, Pos2, Vec2};
use smoothscroll_core::engine::ScrollEngine;
use smoothscroll_core::routing::{resolve_route, Axis, EffectiveConfig, InputSource, RouteInput};
use smoothscroll_core::settings::{AppSettings, MotionOptions, Precision, Theme};
use smoothscroll_platform as platform;
use smoothscroll_platform::{InputDevice, MonitorInfo, RunningApp};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use super::SmoothApp;
use crate::shared::UiRequest;

// ---------------------------------------------------------------------------
// Tray panel placement
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct TrayGeom {
    pub cursor: (i32, i32),
    pub work: (i32, i32, i32, i32),
    pub dpi: u32,
}

pub const TRAY_W: f32 = 384.0;
pub const TRAY_H: f32 = 492.0;

/// Logical work-area size (`width`, `height`) for a tray geometry, applying
/// the same 100%-floored DPI scale as `tray_position`.
fn logical_work_size(geom: &TrayGeom) -> (f32, f32) {
    let scale = (geom.dpi as f32 / 96.0).max(1.0);
    (geom.work.2 as f32 / scale, geom.work.3 as f32 / scale)
}

/// Compact tray panel size capped to the available work area (with an 8 px
/// margin on each side) so small displays never place most of the panel
/// off-screen. The panel content scrolls when the cap is smaller than the
/// historical 492 px height.
pub fn tray_size_for_geom(geom: &TrayGeom) -> Vec2 {
    let (ww, wh) = logical_work_size(geom);
    Vec2::new(
        TRAY_W.min((ww - 16.0).max(200.0)),
        TRAY_H.min((wh - 16.0).max(200.0)),
    )
}

/// Settings window minimum size, lowering the height (and width only if the
/// work area is narrower than the 900 px default) so a small monitor can still
/// show the window. Normal work areas keep the historical 900x600 minimum.
pub fn settings_min_size_for_geom(geom: &TrayGeom) -> Vec2 {
    let (ww, wh) = logical_work_size(geom);
    Vec2::new(
        900.0_f32.min((ww - 16.0).max(200.0)),
        600.0_f32.min((wh - 16.0).max(180.0)),
    )
}

/// Logical (egui-point) position for the tray panel near the click, clamped
/// to the monitor work area.
pub fn tray_position(geom: &TrayGeom, size: Vec2) -> Pos2 {
    let scale = (geom.dpi as f32 / 96.0).max(1.0);
    let cx = geom.cursor.0 as f32 / scale;
    let cy = geom.cursor.1 as f32 / scale;
    let wx = geom.work.0 as f32 / scale;
    let wy = geom.work.1 as f32 / scale;
    let ww = geom.work.2 as f32 / scale;
    let wh = geom.work.3 as f32 / scale;
    let x = (cx - size.x - 10.0).clamp(wx + 8.0, (wx + ww - size.x - 8.0).max(wx + 8.0));
    let y = (cy - size.y - 14.0).clamp(wy + 8.0, (wy + wh - size.y - 8.0).max(wy + 8.0));
    Pos2::new(x, y)
}

/// Logical (egui-point) outer position that centers the full settings window
/// in the monitor work area. Used when switching from the compact tray panel
/// (anchored near the cursor) back to settings: resizing in place would keep
/// the tray panel's top-left, which can push the larger window off-screen when
/// the tray was opened near a screen edge.
pub fn settings_position(geom: &TrayGeom, size: Vec2) -> Pos2 {
    let scale = (geom.dpi as f32 / 96.0).max(1.0);
    let wx = geom.work.0 as f32 / scale;
    let wy = geom.work.1 as f32 / scale;
    let ww = geom.work.2 as f32 / scale;
    let wh = geom.work.3 as f32 / scale;
    let x = if ww > size.x {
        wx + (ww - size.x) / 2.0
    } else {
        wx + 8.0
    };
    let y = if wh > size.y {
        wy + (wh - size.y) / 2.0
    } else {
        wy + 8.0
    };
    Pos2::new(x, y)
}

/// Next/previous index for an arrow-key roving composite (tab list, radio
/// card group, segmented control). Returns `None` for an empty list; clamps at
/// the ends unless `wrap` is set.
pub fn roving_step(current: usize, len: usize, delta: isize, wrap: bool) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let cur = current.min(len - 1) as isize;
    let raw = cur + delta;
    let next = if wrap {
        raw.rem_euclid(len as isize)
    } else {
        raw.clamp(0, len as isize - 1)
    };
    Some(next as usize)
}

// ---------------------------------------------------------------------------
// Theme resolution
// ---------------------------------------------------------------------------

/// Resolve the effective dark-mode flag from the persisted preference and the
/// OS theme reported by egui. Unknown/undetected system theme follows the
/// historical default (dark).
pub fn resolve_dark_pref(theme: Theme, system: Option<egui::Theme>) -> bool {
    match theme {
        Theme::Light => false,
        Theme::Dark => true,
        Theme::System => match system {
            Some(egui::Theme::Dark) => true,
            Some(egui::Theme::Light) => false,
            None => true,
        },
    }
}

/// Resolved theme selection: dark flag for egui's base visuals and whether the
/// high-contrast palette is active.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResolvedTheme {
    pub dark: bool,
    pub high_contrast: bool,
}

/// Pure theme selection given the persisted preference, OS theme and Windows
/// high-contrast flag. Windows high-contrast overrides an explicit Light/Dark
/// preference (accessibility setting wins); it uses the black high-contrast
/// palette with dark base visuals. Non-HC behavior is unchanged.
pub fn resolve_theme_with(
    theme: Theme,
    system: Option<egui::Theme>,
    high_contrast: bool,
) -> ResolvedTheme {
    if high_contrast {
        ResolvedTheme {
            dark: true,
            high_contrast: true,
        }
    } else {
        ResolvedTheme {
            dark: resolve_dark_pref(theme, system),
            high_contrast: false,
        }
    }
}

/// Resolve the active theme, including Windows high-contrast detection.
pub fn resolve_theme(theme: Theme, ctx: &egui::Context) -> ResolvedTheme {
    resolve_theme_with(theme, ctx.system_theme(), platform::high_contrast_active())
}

#[allow(dead_code)]
pub fn resolve_dark(theme: Theme, ctx: &egui::Context) -> bool {
    resolve_theme(theme, ctx).dark
}

// ---------------------------------------------------------------------------
// Hotkey key names
// ---------------------------------------------------------------------------

/// Map egui keys to the accelerator names accepted by `parse_hotkey`.
pub fn accelerator_key_name(key: Key) -> Option<String> {
    let name = key.name();
    let mapped = match name {
        "Escape" => "Esc".to_owned(),
        "Up" => "Up".to_owned(),
        "Down" => "Down".to_owned(),
        "Left" => "Left".to_owned(),
        "Right" => "Right".to_owned(),
        "Space" => "Space".to_owned(),
        "Enter" => "Enter".to_owned(),
        "Tab" => "Tab".to_owned(),
        "Backspace" => "Backspace".to_owned(),
        "Delete" => "Delete".to_owned(),
        "Insert" => "Insert".to_owned(),
        "Home" => "Home".to_owned(),
        "End" => "End".to_owned(),
        "PageUp" => "PageUp".to_owned(),
        "PageDown" => "PageDown".to_owned(),
        other => {
            if other.len() == 1 {
                let ch = other.chars().next().unwrap();
                if ch.is_ascii_alphanumeric() {
                    ch.to_ascii_uppercase().to_string()
                } else {
                    return None;
                }
            } else {
                let rest = other.strip_prefix('F')?;
                let n: u8 = rest.parse().ok()?;
                if (1..=24).contains(&n) {
                    other.to_owned()
                } else {
                    return None;
                }
            }
        }
    };
    Some(mapped)
}

/// Whether a click on the hotkey Record button should toggle recording this
/// frame. A synthetic click (`egui` FAKE_PRIMARY_CLICKED from Space/Enter on a
/// focused button) must not toggle it when `handle_keyboard` /
/// `cancel_hotkey_recording_on_blur_or_click` already ended the recording this
/// frame: that would re-arm the recorder right after a chord was saved (or
/// silently cancel it on a bare Space/Enter).
pub fn record_click_toggles(clicked: bool, recording_ended_this_frame: bool) -> bool {
    clicked && !recording_ended_this_frame
}

/// Build a canonical accelerator string from a captured key name and the
/// physical modifier state, in the same modifier order the core parser emits
/// (`Ctrl+Alt+Shift+Win+Key`). A bare non-function key is rejected so the UI
/// can show the modifier hint. Function keys work on their own, except `F12`:
/// `F12` and `Shift+F12` are reserved system/Steam overlay shortcuts (Steam's
/// screenshot key and overlay key), so F12 requires Ctrl, Alt or Win —
/// matching the core `parse_hotkey` contract (audit F12).
///
/// `win` is passed explicitly because egui-winit on Windows does not report
/// the Super/Win key; the recorder reads it from
/// `platform::current_modifier_state()`.
pub fn recorded_accelerator(
    key_name: &str,
    ctrl: bool,
    alt: bool,
    shift: bool,
    win: bool,
) -> Result<String, ()> {
    let mut parts: Vec<&str> = Vec::new();
    if ctrl {
        parts.push("Ctrl");
    }
    if alt {
        parts.push("Alt");
    }
    if shift {
        parts.push("Shift");
    }
    if win {
        parts.push("Win");
    }
    let has_mod = !parts.is_empty();
    let is_fn = key_name
        .strip_prefix('F')
        .and_then(|n| n.parse::<u8>().ok())
        .is_some_and(|n| (1..=24).contains(&n));
    if !has_mod && !is_fn {
        return Err(());
    }
    // F12 / Shift+F12 are reserved (Steam overlay); only a strong modifier
    // makes F12 bindable. Ctrl+Shift+F12 etc. are fine because Ctrl is present.
    if key_name == "F12" && !(ctrl || alt || win) {
        return Err(());
    }
    parts.push(key_name);
    Ok(parts.join("+"))
}

/// Whether a completed export/import job for `finished` still corresponds to
/// the dialog's current path input. Used to discard stale status text when the
/// user edited the path while the background job was in flight.
pub fn backup_path_matches(input: &str, finished: &std::path::Path) -> bool {
    let trimmed = input.trim();
    !trimmed.is_empty() && std::path::Path::new(trimmed) == finished
}

/// Apply the onboarding wizard's Finish action. Only a first-run finish
/// applies the built-in default feel; replaying the wizard from About/Behavior
/// must not overwrite custom tuning — it just marks onboarding completed.
pub fn finish_onboarding(settings: &mut AppSettings, replay: bool, now_ms: i64) {
    if !replay {
        settings.apply_default_style();
    }
    settings.onboarding_completed_at = Some(now_ms);
}

// ---------------------------------------------------------------------------
// On-demand UI-child file sync helpers
// ---------------------------------------------------------------------------

/// Interval between UI-child file polls; also the repaint cadence that keeps
/// runtime→UI latency below the per-tab repaint schedule.
pub const CLIENT_POLL_INTERVAL: Duration = Duration::from_millis(220);
/// Short settings-lock wait for frame-thread saves: the frame thread never
/// blocks for the full startup/cleanup budget; failures retry via the debounced
/// dirty save with backoff.
pub const CLIENT_SAVE_LOCK_TIMEOUT: Duration = Duration::from_millis(250);
/// Debounce window that coalesces rapid UI edits before writing settings.
pub const CLIENT_SAVE_DEBOUNCE: Duration = Duration::from_millis(150);
/// Floor for the repaint wait while a debounced/retried save is pending.
pub const CLIENT_SAVE_MIN_WAIT: Duration = Duration::from_millis(40);
/// Fallback wake-up when the debounce window is not ready yet and no retry
/// deadline is set.
const CLIENT_SAVE_RETRY_POLL: Duration = Duration::from_millis(80);

/// What the UI frame should do about a dirty direct-save settings snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClientSaveAction {
    /// Debounce elapsed and no retry backoff is pending: persist now.
    SaveNow,
    /// Repaint after this delay and re-evaluate the save state.
    Wait(Duration),
}

/// Decide whether the debounced direct save should run now or when the frame
/// should wake up next. Callers only invoke this while `client_dirty` is set.
pub fn client_save_action(
    now: Instant,
    dirty_since: Option<Instant>,
    retry_at: Option<Instant>,
) -> ClientSaveAction {
    let debounce_ready =
        dirty_since.is_none_or(|t| now.saturating_duration_since(t) >= CLIENT_SAVE_DEBOUNCE);
    let retry_ready = retry_at.is_none_or(|t| now >= t);
    if debounce_ready && retry_ready {
        return ClientSaveAction::SaveNow;
    }
    let retry_wait = retry_at
        .map(|t| t.saturating_duration_since(now))
        .unwrap_or(CLIENT_SAVE_RETRY_POLL);
    let debounce_wait = dirty_since
        .map(|t| CLIENT_SAVE_DEBOUNCE.saturating_sub(now.saturating_duration_since(t)))
        .unwrap_or(Duration::ZERO);
    ClientSaveAction::Wait(retry_wait.max(debounce_wait).max(CLIENT_SAVE_MIN_WAIT))
}

/// True when the 220 ms UI-child file poll is due.
pub fn client_poll_due(last_poll: Instant, now: Instant) -> bool {
    now.saturating_duration_since(last_poll) >= CLIENT_POLL_INTERVAL
}

// -- Write-lock / deferred-success policy (P2-11) ----------------------------

/// What an edit in the UI should do about persistence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClientEditPolicy {
    /// In-process preview (`--ui-only`): edits never persist and never dirty.
    PreviewOnly,
    /// UI child, not write-locked: mark dirty and debounce a save.
    Save,
    /// UI child, write-locked: keep the edit pending (so "Keep current &
    /// unlock" can persist it) without attempting a save; `notify` is true for
    /// the first edit of a locked episode so the user gets one explicit locked
    /// error instead of a silent no-op.
    SaveLocked { notify: bool },
}

/// Policy for a settings edit, given whether this process persists edits, the
/// current write-lock state, and whether the locked error was already shown in
/// this locked episode.
pub fn client_edit_policy(
    direct_save: bool,
    locked: bool,
    locked_notified: bool,
) -> ClientEditPolicy {
    if !direct_save {
        ClientEditPolicy::PreviewOnly
    } else if locked {
        ClientEditPolicy::SaveLocked {
            notify: !locked_notified,
        }
    } else {
        ClientEditPolicy::Save
    }
}

/// What the frame loop's save driver should do for the current dirty state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClientSaveDriver {
    /// Nothing to do (preview mode or no pending edits).
    Idle,
    /// A background save is already in flight: do not start another and do not
    /// schedule a wake (the worker wakes the UI when its event is ready).
    InFlight,
    /// Pending edits are held behind the write lock or an in-flight
    /// unlock/reset job: do not attempt a save and do not spin frames; the lock
    /// release or the unlock/reset completion re-enters `SaveNow`.
    Blocked,
    /// Debounce elapsed (and retry backoff clear): start the background save.
    SaveNow,
    /// Wake up after this delay and re-evaluate.
    Wait(Duration),
}

/// Decide the frame-loop save action for a dirty UI child.
///
/// * `in_flight`: a background save job is already running (`save_in_flight`);
///   waiting for its event always wins so no second writer is started.
/// * `blocked`: settings writes are currently refused by a write lock or an
///   in-flight unlock/reset job. A write lock always wins over the
///   debounce/retry deadlines: pending edits stay dirty and queued success
///   toasts stay deferred until the block is lifted.
pub fn client_save_driver(
    direct_save: bool,
    dirty: bool,
    blocked: bool,
    in_flight: bool,
    now: Instant,
    dirty_since: Option<Instant>,
    retry_at: Option<Instant>,
) -> ClientSaveDriver {
    if !direct_save || !dirty {
        return ClientSaveDriver::Idle;
    }
    if in_flight {
        return ClientSaveDriver::InFlight;
    }
    if blocked {
        return ClientSaveDriver::Blocked;
    }
    match client_save_action(now, dirty_since, retry_at) {
        ClientSaveAction::SaveNow => ClientSaveDriver::SaveNow,
        ClientSaveAction::Wait(wait) => ClientSaveDriver::Wait(wait),
    }
}

/// What the frame thread should do when a background save reports `Saved`.
///
/// A save job is built from `edited` (the shared-settings snapshot at the
/// moment the job was queued), and the worker writes `saved` =
/// merge(`base` → `edited`) onto the latest disk state under the settings lock.
/// `saved` can therefore legitimately differ from `edited` in fields the *UI
/// did not touch*: a concurrent runtime `enabled` toggle, a repaired/restored
/// `settings.json` picked up while the UI was dirty, or any external edit the
/// merge preserved.
///
/// The decision must compare `current` against the `edited` snapshot that was
/// saved — not against `saved`. Comparing `current == saved` conflated "newer
/// local edits arrived" with "the merge pulled in non-UI fields"; treating the
/// stale in-memory snapshot as the newer edit made the follow-up save diff
/// `saved → stale` and write the non-UI fields back to their old values
/// (runtime toggle reverted / restored file overwritten; audit P1-A).
#[derive(Clone, Debug, PartialEq)]
pub enum SaveCommitPlan {
    /// No local edit arrived while the save was in flight (`current == edited`),
    /// or the local diff replayed onto `saved` is already exactly `saved`:
    /// adopt the saved snapshot verbatim (keeping the merged non-UI fields),
    /// clear dirty, release queued success toasts and wake the runtime.
    Adopt { settings: AppSettings },
    /// Newer local edits exist: replay only their diff (`edited → current`)
    /// onto the saved snapshot. The result becomes the new in-memory state and
    /// merge base; the dirty flag/queued toasts must stay so the replayed edits
    /// are saved too (and their toasts only claim success then).
    Replay { settings: AppSettings },
}

/// Decide how a committed `Saved` outcome applies, given the snapshot that was
/// saved (`edited`), the merged snapshot the worker wrote (`saved`) and the
/// current in-memory settings (`current`).
pub fn save_commit_plan(
    edited: &AppSettings,
    saved: &AppSettings,
    current: &AppSettings,
) -> SaveCommitPlan {
    if current == edited {
        // Nothing local changed since the snapshot: any difference between
        // `saved` and `current` was merged from disk and must be kept.
        return SaveCommitPlan::Adopt {
            settings: saved.clone(),
        };
    }
    // Newer local edits exist: replay only the fields that changed since the
    // save snapshot onto `saved`, so non-UI fields the merge pulled in survive
    // the follow-up save.
    let replayed = crate::config::merge_settings_diff(edited, current, saved);
    if replayed == *saved {
        // The newer local edits already match the saved snapshot (e.g. an edit
        // changed a field to the value the merge picked up anyway): no extra
        // save is needed.
        SaveCommitPlan::Adopt {
            settings: saved.clone(),
        }
    } else {
        SaveCommitPlan::Replay { settings: replayed }
    }
}

/// Where unlock/reset persistence may run.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UnlockStoragePlan {
    /// `--ui-only` preview: strictly read-only — update in-memory state only;
    /// never acquire the settings lock or write `settings.json`.
    InMemoryOnly,
    /// UI child: run the unlock/reset write on the background worker.
    BackgroundWorker,
}

pub fn unlock_storage_plan(direct_save: bool) -> UnlockStoragePlan {
    if direct_save {
        UnlockStoragePlan::BackgroundWorker
    } else {
        UnlockStoragePlan::InMemoryOnly
    }
}

/// Built-in defaults snapshot for a reset: keeps the user's language and marks
/// onboarding complete so the wizard does not pop up again. Shared by the
/// background reset job and the read-only `--ui-only` in-memory reset.
pub fn reset_defaults_snapshot(language: &str, now_unix_ms: i64) -> AppSettings {
    AppSettings {
        language: language.to_owned(),
        onboarding_completed_at: Some(now_unix_ms),
        ..AppSettings::default()
    }
}

/// Onboarding completion state after importing a backup: a backup exported
/// before onboarding finished (`None`) must not re-open the wizard in an app
/// that already completed it, so the current completion timestamp is kept.
/// An imported timestamp (including one from another machine) wins; two
/// `None`s stay `None` (the app was never onboarded either).
pub fn onboarding_after_import(current: Option<i64>, imported: Option<i64>) -> Option<i64> {
    match (current, imported) {
        (Some(current), None) => Some(current),
        (_, imported) => imported,
    }
}

/// Apply an imported backup's settings while preserving the current onboarding
/// completion state when the backup has none (see [`onboarding_after_import`]).
pub fn settings_after_import(
    mut imported: AppSettings,
    current_onboarding: Option<i64>,
) -> AppSettings {
    imported.onboarding_completed_at =
        onboarding_after_import(current_onboarding, imported.onboarding_completed_at);
    imported
}

/// What `unlock_keep_current` should do when the on-disk settings file is now
/// valid ("Clean") and there may be local edits that were held behind the lock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CleanUnlockAction {
    /// No pending local edits: adopt the clean disk state.
    AdoptDisk,
    /// Pending local edits exist: merge them onto the clean disk state and save
    /// so "Keep current & unlock" really keeps the current edits.
    SavePendingEdits,
}

pub fn clean_unlock_action(direct_save: bool, pending_dirty: bool) -> CleanUnlockAction {
    if direct_save && pending_dirty {
        CleanUnlockAction::SavePendingEdits
    } else {
        CleanUnlockAction::AdoptDisk
    }
}

/// What to do with a persisted action's success toast.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SuccessToastPlan {
    /// Show it immediately: previews never persist, and a no-op edit on an
    /// unlocked UI child has nothing to save.
    ShowNow,
    /// UI child with a pending (possibly write-locked) edit: queue it and release
    /// it only when the debounced save actually commits (or is discarded).
    Defer,
    /// UI child, write-locked, and the action changed nothing (nothing pending
    /// to save): suppress the success toast — it would never be released and
    /// nothing was persisted. The write-lock banner stays visible.
    SuppressLockedNoop,
}

/// Policy for a success toast after a persisted-settings action.
pub fn plan_success_toast(direct_save: bool, dirty: bool, locked: bool) -> SuccessToastPlan {
    if !direct_save {
        return SuccessToastPlan::ShowNow;
    }
    if dirty {
        return SuccessToastPlan::Defer;
    }
    if locked {
        return SuccessToastPlan::SuppressLockedNoop;
    }
    SuccessToastPlan::ShowNow
}

/// One queued success toast, stored as a translation key + placeholder
/// arguments and rendered against the live dictionary when it is released, so
/// a language switch while the edit was pending (write-lock episode, retry
/// backoff) does not release a toast in the old language.
#[derive(Clone, Debug, PartialEq, Eq)]
enum QueuedToast {
    /// Already-rendered text. Only used by tests to exercise the generic
    /// queue mechanics; production callers queue translation keys so a delayed
    /// toast follows a language switch (see [`PendingSuccessToasts::push_key`]).
    #[cfg(test)]
    Text(String),
    Key {
        key: &'static str,
        args: Vec<(String, String)>,
    },
}

impl QueuedToast {
    fn render(&self, i18n: &crate::i18n::I18n) -> String {
        match self {
            #[cfg(test)]
            Self::Text(text) => text.clone(),
            Self::Key { key, args } if args.is_empty() => i18n.t(key),
            Self::Key { key, args } => {
                let refs: Vec<(&str, &str)> = args
                    .iter()
                    .map(|(name, value)| (name.as_str(), value.as_str()))
                    .collect();
                i18n.tf(key, &refs)
            }
        }
    }
}

/// Queue of success toasts in the UI child. A persisted action queues its
/// success message here; the message is released only when `flush_client_save`
/// reports `Saved`. In preview mode (`--ui-only`, no persistence) messages are
/// shown immediately by the caller.
///
/// Consecutive duplicates collapse (e.g. two generic "Saved" requests in one
/// debounce window), and the queue is bounded so a long failing save cannot
/// accumulate unbounded entries.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PendingSuccessToasts {
    queue: Vec<QueuedToast>,
}

impl PendingSuccessToasts {
    /// At most this many queued success messages; oldest is dropped first.
    pub const MAX: usize = 4;

    fn enqueue(&mut self, direct_save: bool, toast: QueuedToast) -> bool {
        if !direct_save {
            return true;
        }
        if self.queue.last() != Some(&toast) {
            if self.queue.len() >= Self::MAX {
                self.queue.remove(0);
            }
            self.queue.push(toast);
        }
        false
    }

    /// Queue a static-key success toast; it is translated with the live
    /// dictionary when the save commits (or shown immediately in previews).
    pub fn push_key(&mut self, direct_save: bool, key: &'static str) -> bool {
        self.enqueue(
            direct_save,
            QueuedToast::Key {
                key,
                args: Vec::new(),
            },
        )
    }

    /// Queue a `tf` success toast; the key and placeholder args are stored and
    /// rendered when the save commits (so a language switch in between is
    /// reflected in the released toast).
    pub fn push_tf(&mut self, direct_save: bool, key: &'static str, args: &[(&str, &str)]) -> bool {
        self.enqueue(
            direct_save,
            QueuedToast::Key {
                key,
                args: args
                    .iter()
                    .map(|(name, value)| ((*name).to_owned(), (*value).to_owned()))
                    .collect(),
            },
        )
    }

    /// Queue an already-rendered message (test helper for the generic queue
    /// mechanics; production callers use keyed toasts).
    #[cfg(test)]
    pub fn push(&mut self, direct_save: bool, message: &str) -> bool {
        self.enqueue(direct_save, QueuedToast::Text(message.to_owned()))
    }

    /// Resolve the queue for a save outcome: on commit (`true`) the queued
    /// messages are drained, rendered against the live dictionary `i18n`, and
    /// returned in order for display; on any non-commit outcome (still
    /// write-locked, transient failure) they stay queued for the retry.
    pub fn settle(&mut self, committed: bool, i18n: &crate::i18n::I18n) -> Vec<String> {
        if committed {
            std::mem::take(&mut self.queue)
                .iter()
                .map(|toast| toast.render(i18n))
                .collect()
        } else {
            Vec::new()
        }
    }

    /// Drop queued success messages without showing them (edits discarded, e.g.
    /// reset-to-defaults, adopting disk state, or a runtime settings reload).
    pub fn clear(&mut self) {
        self.queue.clear();
    }

    #[allow(dead_code)] // used by queue-policy unit tests; kept for parity with Vec
    pub fn len(&self) -> usize {
        self.queue.len()
    }

    #[allow(dead_code)]
    pub fn is_empty(&self) -> bool {
        self.queue.is_empty()
    }
}

// -- Backup import guard (P2-5) ----------------------------------------------

/// Maximum backup size accepted for import. A settings backup is a small JSON
/// document (the live file is a few tens of KB); anything larger is rejected
/// before `read_to_string` so a wrong/huge file cannot freeze or OOM the UI
/// thread while it reads and parses on the frame thread.
pub const MAX_BACKUP_IMPORT_BYTES: u64 = 2 * 1024 * 1024;

/// Validate a user-selected backup file path before reading it: it must be a
/// regular file no larger than [`MAX_BACKUP_IMPORT_BYTES`]. Returns a
/// user-facing error detail on failure (the caller wraps it in
/// `native.import_fail`).
pub fn validate_backup_import_path(path: &std::path::Path) -> Result<(), String> {
    let meta = std::fs::metadata(path).map_err(|e| format!("cannot read file: {e}"))?;
    if !meta.is_file() {
        return Err("not a regular file".to_owned());
    }
    backup_import_size_error(meta.len())
}

/// Pure size check split from the filesystem probe so the limit is unit-tested
/// without allocating multi-megabyte fixtures.
pub fn backup_import_size_error(len: u64) -> Result<(), String> {
    if len > MAX_BACKUP_IMPORT_BYTES {
        Err(format!(
            "backup file is too large ({len} bytes; limit {MAX_BACKUP_IMPORT_BYTES} bytes)"
        ))
    } else {
        Ok(())
    }
}

/// Short label used in logs when a forwarded cross-process UI request is
/// applied by the already-open UI child.
pub fn ui_request_label(request: &UiRequest) -> &'static str {
    match request {
        UiRequest::ShowSettings => "settings",
        UiRequest::ShowTray { .. } => "tray",
    }
}

// ---------------------------------------------------------------------------
// A/B comparison state and pure simulation
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DemoScenario {
    Single,
    Rolling,
    Reversal,
    Flick,
}

impl DemoScenario {
    pub const ALL: [DemoScenario; 4] = [
        DemoScenario::Single,
        DemoScenario::Rolling,
        DemoScenario::Reversal,
        DemoScenario::Flick,
    ];

    #[cfg(test)]
    pub fn key(self) -> &'static str {
        match self {
            DemoScenario::Single => "demo_single",
            DemoScenario::Rolling => "demo_rolling",
            DemoScenario::Reversal => "demo_reversal",
            DemoScenario::Flick => "demo_flick",
        }
    }

    fn events(self) -> Vec<(f64, f64)> {
        match self {
            DemoScenario::Single => vec![(0.0, -120.0)],
            DemoScenario::Rolling => (0..12).map(|i| (i as f64 * 50.0, -120.0)).collect(),
            DemoScenario::Reversal => {
                let mut v: Vec<(f64, f64)> = (0..5).map(|i| (i as f64 * 50.0, -120.0)).collect();
                v.extend((0..5).map(|i| (250.0 + i as f64 * 50.0, 120.0)));
                v
            }
            DemoScenario::Flick => vec![
                (0.0, -120.0),
                (60.0, -120.0),
                (100.0, -120.0),
                (120.0, -120.0),
            ],
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct SimResult {
    /// Cumulative emitted output at each simulation tick (time ms, cumulative units).
    pub series: Vec<(f64, f64)>,
    pub total: f64,
    pub first_output: Option<i32>,
    pub settle_ms: f64,
    pub n_rows: usize,
}

fn event_times(events: &[(f64, f64)]) -> Vec<f64> {
    events.iter().map(|(t, _)| *t).collect()
}

/// Run the same engine used for real input at a logical 120 Hz.
pub fn simulate(
    settings: &AppSettings,
    scenario: DemoScenario,
    reference: bool,
    include_advanced: bool,
) -> SimResult {
    let mut s = settings.clone();
    if reference {
        s.motion_options = MotionOptions::default();
        // Reference is the old engine path: legacy ease/precision, no V3.
    } else if !include_advanced {
        s.motion_options.precision = Precision::Legacy;
        s.motion_options.detent_cadence = false;
        s.motion_options.flick_momentum = false;
        s.motion_options.cancel_on_reversal = true;
    }
    s.enabled = true;
    let input = RouteInput {
        process_name: "abi-demo.exe",
        monitor_device_name: "",
        monitor_height_px: 1080.0,
        device_key: None,
        modifiers: smoothscroll_core::routing::Modifiers::default(),
        axis: Axis::Vertical,
        source: InputSource::Wheel,
        delta: -120,
        target_elevated: false,
        target_windows_app: false,
        os_reduce_motion: false,
        own_window: false,
    };
    let decision = resolve_route(&s, &input);
    let eff: EffectiveConfig = decision.effective;
    let events = scenario.events();
    let times = event_times(&events);
    let mut engine = ScrollEngine::new();
    let dt = 1000.0 / 120.0;
    let mut now = 0.0f64;
    let mut ei = 0usize;
    let mut emitted = 0.0f64;
    let mut series = Vec::new();
    let mut first_output = None;
    let mut last_output_ms = 0.0f64;
    let mut rows = 0usize;
    for _ in 0..2400 {
        now += dt;
        while ei < events.len() && times[ei] <= now + 1e-9 {
            engine.on_wheel(
                Axis::Vertical,
                events[ei].1,
                events[ei].0,
                &eff,
                InputSource::Wheel,
            );
            ei += 1;
        }
        let outs = engine.step(dt, now);
        for o in &outs {
            if first_output.is_none() && o.delta != 0 {
                first_output = Some(o.delta);
            }
            emitted += o.delta as f64;
            rows += 1;
            last_output_ms = now;
        }
        series.push((now, emitted));
        if ei == events.len() && !engine.has_pending() {
            break;
        }
    }
    SimResult {
        series,
        total: emitted,
        first_output,
        settle_ms: last_output_ms,
        n_rows: rows,
    }
}

/// Coalescing window for settings-only A/B resimulations while a slider is
/// dragged. Structural changes (first sync, scenario, advanced toggle) and
/// changes while a preview is playing bypass the window.
pub const AB_SETTINGS_COALESCE: Duration = Duration::from_millis(80);

/// Inputs that produced the cached A/B results. Compared by value each frame
/// instead of serialising the whole settings tree.
#[derive(Clone, Debug)]
struct SyncedInputs {
    settings: AppSettings,
    scenario: DemoScenario,
    include_advanced: bool,
}

pub struct AbState {
    pub scenario: DemoScenario,
    pub include_advanced: bool,
    pub playing: bool,
    pub started: Option<Instant>,
    /// Inputs that produced the cached `a`/`b`; `None` before the first sync.
    synced: Option<SyncedInputs>,
    /// When the cached results were last simulated (coalescing clock).
    last_resim: Option<Instant>,
    pub a: Option<SimResult>,
    pub b: Option<SimResult>,
    pub duration_ms: f64,
}

impl AbState {
    pub fn new() -> Self {
        Self {
            scenario: DemoScenario::Rolling,
            include_advanced: true,
            playing: false,
            started: None,
            synced: None,
            last_resim: None,
            a: None,
            b: None,
            duration_ms: 1000.0,
        }
    }

    /// Recompute A and B when the inputs changed. The common path (unchanged
    /// inputs) is a plain value comparison and does no simulation or cloning.
    ///
    /// Rapid settings-only edits (slider drags) while idle are coalesced to at
    /// most one resimulation per [`AB_SETTINGS_COALESCE`]; the view wakes up
    /// after [`Self::coalesce_delay`] to render the final value.
    pub fn sync(&mut self, settings: &AppSettings) {
        self.sync_at(settings, Instant::now());
    }

    /// Deterministic core of [`Self::sync`] with an injected clock.
    pub fn sync_at(&mut self, settings: &AppSettings, now: Instant) {
        self.resimulate(settings, now, false);
    }

    /// Resimulate immediately, bypassing the coalescing window. Used when the
    /// user starts playback while a slider edit is still pending, so Play
    /// always runs against the values currently shown.
    pub fn sync_now(&mut self, settings: &AppSettings) {
        self.resimulate(settings, Instant::now(), true);
    }

    fn resimulate(&mut self, settings: &AppSettings, now: Instant, force: bool) {
        if !self.needs_sync(settings) {
            return;
        }
        // Structural changes (including the very first sync) and changes while
        // a preview is playing resimulate immediately; idle settings-only
        // changes wait for the coalescing window unless forced.
        let structural = self.synced.as_ref().is_none_or(|s| {
            s.scenario != self.scenario || s.include_advanced != self.include_advanced
        });
        if !force && !structural && !self.playing {
            if let Some(last) = self.last_resim {
                if now.saturating_duration_since(last) < AB_SETTINGS_COALESCE {
                    return;
                }
            }
        }
        let a = simulate(settings, self.scenario, true, self.include_advanced);
        let b = simulate(settings, self.scenario, false, self.include_advanced);
        self.duration_ms = a.settle_ms.max(b.settle_ms).max(300.0) + 120.0;
        self.a = Some(a);
        self.b = Some(b);
        // Clone the inputs only when we actually resimulated, so subsequent
        // frames can detect changes without serialising or cloning settings.
        self.synced = Some(SyncedInputs {
            settings: settings.clone(),
            scenario: self.scenario,
            include_advanced: self.include_advanced,
        });
        self.last_resim = Some(now);
        self.playing = false;
        self.started = None;
    }

    /// True when the cached A/B results do not match these inputs. A true
    /// result does not guarantee the next [`Self::sync`] resimulates right
    /// away: an idle settings-only change may still be inside the coalescing
    /// window (see [`Self::coalesce_delay`]).
    pub fn needs_sync(&self, settings: &AppSettings) -> bool {
        match &self.synced {
            None => true,
            Some(s) => {
                s.scenario != self.scenario
                    || s.include_advanced != self.include_advanced
                    || s.settings != *settings
            }
        }
    }

    /// Remaining wait before a pending idle settings-only change may
    /// resimulate. Zero when a resimulation would run immediately (first sync,
    /// structural change, or playing); only meaningful while
    /// [`Self::needs_sync`] is true.
    pub fn coalesce_delay(&self) -> Duration {
        self.coalesce_delay_at(Instant::now())
    }

    /// Deterministic core of [`Self::coalesce_delay`].
    pub fn coalesce_delay_at(&self, now: Instant) -> Duration {
        let Some(last) = self.last_resim else {
            return Duration::ZERO;
        };
        let structural = self.synced.as_ref().is_none_or(|s| {
            s.scenario != self.scenario || s.include_advanced != self.include_advanced
        });
        if structural || self.playing {
            return Duration::ZERO;
        }
        AB_SETTINGS_COALESCE.saturating_sub(now.saturating_duration_since(last))
    }

    pub fn play(&mut self) {
        self.playing = true;
        self.started = Some(Instant::now());
    }

    pub fn reset(&mut self) {
        self.playing = false;
        self.started = None;
    }

    /// Playback position (ms) and whether still playing.
    pub fn playhead(&mut self) -> (f64, bool) {
        if !self.playing {
            return (0.0, false);
        }
        let elapsed = self
            .started
            .map(|s| s.elapsed().as_secs_f64() * 1000.0)
            .unwrap_or(0.0);
        self.playhead_at(elapsed)
    }

    /// Deterministic core of [`Self::playhead`]: map an elapsed playback time
    /// to `(position_ms, still_playing)`, stopping at `duration_ms`.
    fn playhead_at(&mut self, elapsed_ms: f64) -> (f64, bool) {
        if !self.playing {
            return (0.0, false);
        }
        if elapsed_ms >= self.duration_ms {
            self.playing = false;
            (self.duration_ms, false)
        } else {
            (elapsed_ms, true)
        }
    }

    pub fn value_at(sim: &SimResult, t_ms: f64) -> f64 {
        if sim.series.is_empty() {
            return 0.0;
        }
        if t_ms <= sim.series[0].0 {
            return sim.series[0].1;
        }
        let last = sim.series[sim.series.len() - 1];
        if t_ms >= last.0 {
            return last.1;
        }
        let idx = sim.series.partition_point(|(t, _)| *t <= t_ms);
        if idx == 0 {
            return sim.series[0].1;
        }
        let (t0, v0) = sim.series[idx - 1];
        let (t1, v1) = sim.series[idx];
        if (t1 - t0).abs() < 1e-9 {
            v1
        } else {
            v0 + (v1 - v0) * ((t_ms - t0) / (t1 - t0))
        }
    }
}

impl Default for AbState {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// Borrowed i18n helper
// ---------------------------------------------------------------------------

/// Borrowed counterpart of [`SmoothApp::t`] for static translation keys.
///
/// The returned `&str` borrows the flattened locale dictionary directly, so
/// widget helpers that take `&str` (and `format!` arguments) do not allocate an
/// intermediate `String` per frame. Dynamic keys (`format!`-built keys, runtime
/// variables) keep using [`SmoothApp::t`].
impl SmoothApp {
    #[inline]
    pub fn t_ref<'a>(&'a self, key: &'a str) -> &'a str {
        self.i18n.t_ref(key)
    }
}

// ---------------------------------------------------------------------------
// Cached system enumerations
// ---------------------------------------------------------------------------

/// Monitors only change on display hot-plug / display-setting changes, so the
/// Apps tab and Assign dialog keep a short-lived snapshot instead of
/// enumerating displays every frame.
pub const MONITORS_TTL: Duration = Duration::from_secs(5);

/// Background refresh cadence for the Game Mode running-apps list and the
/// Devices input-device list. Both used to enumerate synchronously on the
/// frame thread every ~10 s.
pub const BG_LIST_TTL: Duration = Duration::from_secs(10);

/// Repaint cadence while a background list is still loading. The tab asks for
/// this until the worker publishes so the list appears without waiting for the
/// idle fallback (and without blocking the frame thread).
pub const BG_REFRESH_REPAINT: Duration = Duration::from_millis(180);

/// True when a cache entry that last completed a load at `last` (or never)
/// should be refreshed at `now`. `saturating_duration_since` treats a clock
/// that appears to go backwards as "not due" instead of refreshing per frame.
pub fn refresh_due(last: Option<Instant>, now: Instant, ttl: Duration) -> bool {
    last.is_none_or(|t| now.saturating_duration_since(t) >= ttl)
}

fn lock_unpoisoned<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

// -- Monitors (synchronous, short TTL) --------------------------------------

struct MonitorCache {
    monitors: Arc<Vec<MonitorInfo>>,
    refreshed_at: Option<Instant>,
}

static MONITOR_CACHE: OnceLock<Mutex<MonitorCache>> = OnceLock::new();

fn monitor_cache() -> &'static Mutex<MonitorCache> {
    MONITOR_CACHE.get_or_init(|| {
        Mutex::new(MonitorCache {
            monitors: Arc::new(Vec::new()),
            refreshed_at: None,
        })
    })
}

/// Cached monitor list for the Apps tab and Assign dialog.
///
/// Enumerates the displays on the first call and whenever [`MONITORS_TTL`]
/// elapsed since the last snapshot; every other call is an `Arc` clone. The
/// enumeration runs without the cache lock held, so concurrent callers never
/// serialize behind the Win32 call, and a caller that queued behind another
/// refresh returns the newer snapshot instead of re-enumerating / overwriting
/// it with an older result.
pub fn cached_monitors(now: Instant) -> Arc<Vec<MonitorInfo>> {
    {
        let slot = lock_unpoisoned(monitor_cache());
        if !refresh_due(slot.refreshed_at, now, MONITORS_TTL) {
            return Arc::clone(&slot.monitors);
        }
    }
    let fresh = Arc::new(platform::list_monitors());
    let mut slot = lock_unpoisoned(monitor_cache());
    if !refresh_due(slot.refreshed_at, now, MONITORS_TTL) {
        // Another caller refreshed while we were enumerating; keep the newer
        // snapshot instead of overwriting it with our older enumeration.
        return Arc::clone(&slot.monitors);
    }
    slot.monitors = Arc::clone(&fresh);
    slot.refreshed_at = Some(now);
    fresh
}

// -- Background-refreshed lists (running apps, input devices) --------------

/// Pure state machine for a background-refreshed list cache.
///
/// Kept separate from the worker threads and `Arc` payload so the TTL /
/// in-flight / generation rules are unit-tested deterministically:
///
/// * first load and stale loads (`loaded_at` missing or older than the TTL)
///   start exactly one worker;
/// * only the current generation may publish; a superseded or duplicate
///   completion is ignored, so an older load never overwrites newer data;
/// * a completed attempt always stamps `loaded_at` (even on failure), so a
///   failing platform call retries after the TTL instead of spinning per frame;
/// * a manual refresh bypasses the TTL and, if clicked while a worker is in
///   flight, triggers one more load after it finishes.
#[derive(Debug, Default)]
struct RefreshState {
    /// When the most recent load attempt completed, if any.
    loaded_at: Option<Instant>,
    /// When the in-flight worker was started, if any.
    started_at: Option<Instant>,
    /// Monotonic token handed to each spawned worker.
    generation: u64,
    /// A manual refresh was requested; ignore the TTL for the next start.
    forced: bool,
}

impl RefreshState {
    fn is_refreshing(&self) -> bool {
        self.started_at.is_some()
    }

    /// Whether a worker should be spawned at `now`: first load, TTL elapsed
    /// since the last completed attempt, or a forced refresh; never while a
    /// worker is already in flight.
    fn should_start(&self, now: Instant, ttl: Duration) -> bool {
        !self.is_refreshing() && (self.forced || refresh_due(self.loaded_at, now, ttl))
    }

    /// Mark a worker as in flight and return its generation token.
    fn begin(&mut self, now: Instant) -> u64 {
        self.started_at = Some(now);
        self.forced = false;
        self.generation = self.generation.wrapping_add(1);
        self.generation
    }

    /// Record a completed worker attempt. Returns `true` when `generation` is
    /// still the current worker (so its payload may be published); a
    /// superseded worker's result is dropped.
    fn finish(&mut self, generation: u64, now: Instant) -> bool {
        if self.started_at.is_none() || generation != self.generation {
            return false;
        }
        self.started_at = None;
        self.loaded_at = Some(now);
        true
    }

    /// Clear the in-flight flag when the worker could not be spawned at all.
    /// The old snapshot and TTL stay untouched and `forced` is restored so the
    /// next call retries instead of silently dropping the request.
    fn abort(&mut self, generation: u64) {
        if self.started_at.is_some() && generation == self.generation {
            self.started_at = None;
            self.forced = true;
        }
    }

    /// Request an immediate refresh once the current worker (if any) finishes.
    fn force(&mut self) {
        self.forced = true;
    }
}

struct BgCache<T> {
    data: Arc<Vec<T>>,
    state: RefreshState,
}

impl<T> BgCache<T> {
    fn new() -> Self {
        Self {
            data: Arc::new(Vec::new()),
            state: RefreshState::default(),
        }
    }
}

static RUNNING_APPS_CACHE: OnceLock<Mutex<BgCache<RunningApp>>> = OnceLock::new();
static INPUT_DEVICES_CACHE: OnceLock<Mutex<BgCache<InputDevice>>> = OnceLock::new();

fn running_apps_cache() -> &'static Mutex<BgCache<RunningApp>> {
    RUNNING_APPS_CACHE.get_or_init(|| Mutex::new(BgCache::new()))
}

fn input_devices_cache() -> &'static Mutex<BgCache<InputDevice>> {
    INPUT_DEVICES_CACHE.get_or_init(|| Mutex::new(BgCache::new()))
}

/// Return the current snapshot immediately (`Arc` clone) together with whether
/// a worker is still in flight, and when the snapshot is missing or stale,
/// spawn one named worker thread that runs `load`, then publishes the result
/// only if its generation is still current.
///
/// Both values are copied under the same cache lock (after any due worker was
/// spawned), so a publish that lands while the caller reads cannot be missed:
/// while the flag is `true` the caller keeps repainting, and once it turns
/// `false` the returned snapshot already contains the published result.
fn cached_bg_list_with_state<T, F>(
    cache: &'static Mutex<BgCache<T>>,
    now: Instant,
    ttl: Duration,
    thread_name: &'static str,
    load: F,
) -> (Arc<Vec<T>>, bool)
where
    T: Send + Sync + 'static,
    F: FnOnce() -> Vec<T> + Send + 'static,
{
    let start = {
        let mut slot = lock_unpoisoned(cache);
        if slot.state.should_start(now, ttl) {
            Some(slot.state.begin(now))
        } else {
            None
        }
    };
    if let Some(generation) = start {
        let spawned = std::thread::Builder::new()
            .name(thread_name.to_owned())
            .spawn(move || {
                // Convert a panic into a normal failed attempt: the in-flight
                // flag must always be cleared so the UI stops waiting.
                let loaded = std::panic::catch_unwind(std::panic::AssertUnwindSafe(load));
                let mut slot = lock_unpoisoned(cache);
                if slot.state.finish(generation, Instant::now()) {
                    if let Ok(data) = loaded {
                        slot.data = Arc::new(data);
                    }
                }
            });
        if spawned.is_err() {
            let mut slot = lock_unpoisoned(cache);
            slot.state.abort(generation);
        }
    }
    let slot = lock_unpoisoned(cache);
    (Arc::clone(&slot.data), slot.state.is_refreshing())
}

/// Snapshot-only counterpart of [`cached_bg_list_with_state`], kept for the
/// Game Mode tab and as the established cache-read API.
fn cached_bg_list<T, F>(
    cache: &'static Mutex<BgCache<T>>,
    now: Instant,
    ttl: Duration,
    thread_name: &'static str,
    load: F,
) -> Arc<Vec<T>>
where
    T: Send + Sync + 'static,
    F: FnOnce() -> Vec<T> + Send + 'static,
{
    cached_bg_list_with_state(cache, now, ttl, thread_name, load).0
}

/// Force the next cache read to start a background reload even inside the TTL,
/// then return the current snapshot immediately. The stale snapshot stays
/// visible while the worker runs; a click while a worker is already in flight
/// never spawns a concurrent duplicate, it schedules one more load after the
/// current one finishes.
fn force_refresh_bg_list<T, F>(
    cache: &'static Mutex<BgCache<T>>,
    now: Instant,
    ttl: Duration,
    thread_name: &'static str,
    load: F,
) -> Arc<Vec<T>>
where
    T: Send + Sync + 'static,
    F: FnOnce() -> Vec<T> + Send + 'static,
{
    lock_unpoisoned(cache).state.force();
    cached_bg_list(cache, now, ttl, thread_name, load)
}

/// Background-refreshed running-apps snapshot for the Game Mode tab. Returns
/// the latest published list immediately (`Arc` clone; empty before the first
/// load completes) and spawns a worker when the snapshot is missing or older
/// than [`BG_LIST_TTL`]. Never blocks the frame thread on process enumeration.
pub fn cached_running_apps(now: Instant) -> Arc<Vec<RunningApp>> {
    cached_bg_list(
        running_apps_cache(),
        now,
        BG_LIST_TTL,
        "ss-running-apps",
        platform::list_running_apps,
    )
}

/// True while a running-apps worker is in flight. Game Mode requests a short
/// repaint until this clears so the list appears within a few hundred ms.
pub fn running_apps_refreshing() -> bool {
    lock_unpoisoned(running_apps_cache()).state.is_refreshing()
}

/// Coherent `(snapshot, refreshing)` read for the Assign/Excluded dialogs: asks
/// the same running-apps cache as [`cached_running_apps`] (spawning a worker
/// when missing, stale, or forced) and reports the in-flight flag under the
/// same lock as the snapshot. Dialogs refresh their list from this every frame
/// and schedule a short repaint only while `refreshing` is true, so a publish
/// landing between two separate cache calls can never be missed and an idle
/// dialog never repaints.
pub fn running_apps_frame(now: Instant) -> (Arc<Vec<RunningApp>>, bool) {
    cached_bg_list_with_state(
        running_apps_cache(),
        now,
        BG_LIST_TTL,
        "ss-running-apps",
        platform::list_running_apps,
    )
}

/// Assign/Excluded dialog ↻ buttons: force a background re-enumeration even
/// within [`BG_LIST_TTL`]. Returns the current snapshot immediately (`Arc`
/// clone) so the dialog keeps its list visible (stale-while-refresh) while the
/// worker reloads; one in-flight worker at a time, generation-checked publish.
pub fn force_refresh_running_apps(now: Instant) -> Arc<Vec<RunningApp>> {
    force_refresh_bg_list(
        running_apps_cache(),
        now,
        BG_LIST_TTL,
        "ss-running-apps",
        platform::list_running_apps,
    )
}

/// Timestamp of the last completed running-apps load attempt (success, empty
/// result, or caught failure), if any. Test-only introspection of the cache.
#[cfg(test)]
pub fn running_apps_loaded_at() -> Option<Instant> {
    lock_unpoisoned(running_apps_cache()).state.loaded_at
}

/// True once at least one running-apps load attempt has completed, so the
/// initial loading state is over. Test-only introspection of the cache.
#[cfg(test)]
pub fn running_apps_ready() -> bool {
    running_apps_loaded_at().is_some()
}

/// Background-refreshed input-device snapshot for the Devices tab. Same
/// contract as [`cached_running_apps`].
pub fn cached_input_devices(now: Instant) -> Arc<Vec<InputDevice>> {
    cached_bg_list(
        input_devices_cache(),
        now,
        BG_LIST_TTL,
        "ss-input-devices",
        platform::list_input_devices,
    )
}

/// True while an input-device worker is in flight.
pub fn input_devices_refreshing() -> bool {
    lock_unpoisoned(input_devices_cache()).state.is_refreshing()
}

/// Devices ↻ button: force a background re-enumeration even within the TTL.
/// The current snapshot stays visible until the worker publishes the new one.
pub fn refresh_input_devices(now: Instant) {
    let _ = force_refresh_bg_list(
        input_devices_cache(),
        now,
        BG_LIST_TTL,
        "ss-input-devices",
        platform::list_input_devices,
    );
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shared::Tab;
    use crate::shared::UiRequestFile;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const ALL_TABS: [Tab; 7] = [
        Tab::Scroll,
        Tab::Advanced,
        Tab::Apps,
        Tab::Devices,
        Tab::GameMode,
        Tab::Behavior,
        Tab::About,
    ];

    fn assert_pos(actual: Pos2, x: f32, y: f32) {
        assert!(
            (actual.x - x).abs() < 1e-3 && (actual.y - y).abs() < 1e-3,
            "expected ({x}, {y}), got ({}, {})",
            actual.x,
            actual.y
        );
    }

    fn abs_time(ms: i64) -> Instant {
        // Instant has no absolute epoch; build a reference point and offset.
        let base = Instant::now();
        if ms >= 0 {
            base + Duration::from_millis(ms as u64)
        } else {
            base - Duration::from_millis((-ms) as u64)
        }
    }

    // -- tray_position -----------------------------------------------------

    #[test]
    fn tray_position_places_panel_above_left_of_cursor() {
        let geom = TrayGeom {
            cursor: (1800, 1060),
            work: (0, 0, 1920, 1080),
            dpi: 96,
        };
        // x = 1800 - 384 - 10 = 1406; y = 1060 - 492 - 14 = 554.
        assert_pos(
            tray_position(&geom, Vec2::new(TRAY_W, TRAY_H)),
            1406.0,
            554.0,
        );
    }

    #[test]
    fn tray_position_clamps_to_top_left_work_area_margin() {
        let geom = TrayGeom {
            cursor: (5, 5),
            work: (0, 0, 1920, 1080),
            dpi: 96,
        };
        assert_pos(tray_position(&geom, Vec2::new(TRAY_W, TRAY_H)), 8.0, 8.0);
    }

    #[test]
    fn tray_position_clamps_to_bottom_right_work_area_margin() {
        let geom = TrayGeom {
            cursor: (2500, 2000),
            work: (0, 0, 1920, 1080),
            dpi: 96,
        };
        // max x = 1920 - 384 - 8 = 1528; max y = 1080 - 492 - 8 = 580.
        assert_pos(
            tray_position(&geom, Vec2::new(TRAY_W, TRAY_H)),
            1528.0,
            580.0,
        );
    }

    #[test]
    fn tray_position_scales_physical_geometry_by_dpi() {
        // 150% DPI: physical 2880x1620 work area -> logical 1920x1080.
        let geom = TrayGeom {
            cursor: (1833, 1033),
            work: (0, 0, 2880, 1620),
            dpi: 144,
        };
        // logical cursor = (1222, 688.667); pos = (828, 182.667).
        assert_pos(
            tray_position(&geom, Vec2::new(TRAY_W, TRAY_H)),
            828.0,
            688.666_7 - TRAY_H - 14.0,
        );
    }

    #[test]
    fn tray_position_keeps_multi_monitor_work_offset() {
        // Secondary monitor starts at x=1920; cursor near its right edge.
        let geom = TrayGeom {
            cursor: (3700, 100),
            work: (1920, 0, 1920, 1080),
            dpi: 96,
        };
        // x = 3700 - 384 - 10 = 3306 (within [1928, 3448]); y clamps to 8.
        assert_pos(tray_position(&geom, Vec2::new(TRAY_W, TRAY_H)), 3306.0, 8.0);
    }

    #[test]
    fn tray_position_floors_scale_at_100_percent() {
        // dpi 48 -> 0.5 raw scale, floored to 1.0 like the original code.
        let geom = TrayGeom {
            cursor: (1800, 1060),
            work: (0, 0, 1920, 1080),
            dpi: 48,
        };
        assert_pos(
            tray_position(&geom, Vec2::new(TRAY_W, TRAY_H)),
            1406.0,
            554.0,
        );
    }

    #[test]
    fn tray_position_handles_work_area_smaller_than_panel() {
        let geom = TrayGeom {
            cursor: (150, 150),
            work: (0, 0, 300, 300),
            dpi: 96,
        };
        // Upper clamp collapses to the min clamp: both axes pin to +8.
        assert_pos(tray_position(&geom, Vec2::new(TRAY_W, TRAY_H)), 8.0, 8.0);
    }

    #[test]
    fn settings_position_centers_in_work_area_at_dpi_scale() {
        // 3840x2160 physical? Use the 2880x1800 / 175% desktop from the
        // screenshot run: logical work area 1645.7x1028.6, settings 1040x720.
        let geom = TrayGeom {
            cursor: (2800, 800),
            work: (0, 0, 2880, 1800),
            dpi: 168,
        };
        let pos = settings_position(&geom, Vec2::new(1040.0, 720.0));
        assert!(
            (pos.x - (2880.0 / 1.75 - 1040.0) / 2.0).abs() < 0.01,
            "{pos:?}"
        );
        assert!(
            (pos.y - (1800.0 / 1.75 - 720.0) / 2.0).abs() < 0.01,
            "{pos:?}"
        );
        // Switching back from a tray panel at the right edge therefore lands
        // centered (physical ~530,270) instead of keeping the tray's x=1968.
        assert!(pos.x * 1.75 < 600.0);
    }

    #[test]
    fn settings_position_handles_tiny_work_area() {
        let geom = TrayGeom {
            cursor: (10, 10),
            work: (0, 0, 300, 300),
            dpi: 96,
        };
        assert_pos(settings_position(&geom, Vec2::new(1040.0, 720.0)), 8.0, 8.0);
    }

    #[test]
    fn roving_step_wraps_and_clamps() {
        assert_eq!(roving_step(0, 4, -1, true), Some(3));
        assert_eq!(roving_step(3, 4, 1, true), Some(0));
        assert_eq!(roving_step(1, 4, 1, true), Some(2));
        assert_eq!(roving_step(0, 4, -1, false), Some(0));
        assert_eq!(roving_step(3, 4, 1, false), Some(3));
        assert_eq!(roving_step(9, 4, 0, true), Some(3));
        assert_eq!(roving_step(0, 0, 1, true), None);
        // 2D mode grid: Up/Down step by the column count and wrap.
        assert_eq!(roving_step(1, 4, 4, true), Some(1));
        assert_eq!(roving_step(1, 4, -4, true), Some(1));
    }

    // -- theme resolution --------------------------------------------------

    #[test]
    fn resolve_dark_pref_honours_explicit_theme() {
        assert!(!resolve_dark_pref(Theme::Light, Some(egui::Theme::Dark)));
        assert!(!resolve_dark_pref(Theme::Light, None));
        assert!(resolve_dark_pref(Theme::Dark, Some(egui::Theme::Light)));
        assert!(resolve_dark_pref(Theme::Dark, None));
    }

    #[test]
    fn resolve_dark_pref_system_follows_os_with_dark_default() {
        assert!(resolve_dark_pref(Theme::System, Some(egui::Theme::Dark)));
        assert!(!resolve_dark_pref(Theme::System, Some(egui::Theme::Light)));
        assert!(resolve_dark_pref(Theme::System, None));
    }

    #[test]
    fn resolve_dark_wrapper_uses_context_system_theme() {
        let ctx = egui::Context::default();
        assert!(!resolve_dark(Theme::Light, &ctx));
        assert!(resolve_dark(Theme::Dark, &ctx));
        // A fresh context reports no system theme -> dark fallback.
        assert!(resolve_dark(Theme::System, &ctx));
    }

    // -- accelerator_key_name ---------------------------------------------

    #[test]
    fn accelerator_key_name_maps_special_keys() {
        assert_eq!(accelerator_key_name(Key::Escape).as_deref(), Some("Esc"));
        assert_eq!(accelerator_key_name(Key::ArrowUp).as_deref(), Some("Up"));
        assert_eq!(
            accelerator_key_name(Key::ArrowDown).as_deref(),
            Some("Down")
        );
        assert_eq!(
            accelerator_key_name(Key::ArrowLeft).as_deref(),
            Some("Left")
        );
        assert_eq!(
            accelerator_key_name(Key::ArrowRight).as_deref(),
            Some("Right")
        );
        assert_eq!(accelerator_key_name(Key::Space).as_deref(), Some("Space"));
        assert_eq!(accelerator_key_name(Key::Enter).as_deref(), Some("Enter"));
        assert_eq!(accelerator_key_name(Key::Tab).as_deref(), Some("Tab"));
        assert_eq!(
            accelerator_key_name(Key::Backspace).as_deref(),
            Some("Backspace")
        );
        assert_eq!(accelerator_key_name(Key::Delete).as_deref(), Some("Delete"));
        assert_eq!(accelerator_key_name(Key::Insert).as_deref(), Some("Insert"));
        assert_eq!(accelerator_key_name(Key::Home).as_deref(), Some("Home"));
        assert_eq!(accelerator_key_name(Key::End).as_deref(), Some("End"));
        assert_eq!(accelerator_key_name(Key::PageUp).as_deref(), Some("PageUp"));
        assert_eq!(
            accelerator_key_name(Key::PageDown).as_deref(),
            Some("PageDown")
        );
    }

    #[test]
    fn accelerator_key_name_maps_letters_digits_and_function_keys() {
        assert_eq!(accelerator_key_name(Key::A).as_deref(), Some("A"));
        assert_eq!(accelerator_key_name(Key::S).as_deref(), Some("S"));
        assert_eq!(accelerator_key_name(Key::Num0).as_deref(), Some("0"));
        assert_eq!(accelerator_key_name(Key::Num7).as_deref(), Some("7"));
        assert_eq!(accelerator_key_name(Key::F1).as_deref(), Some("F1"));
        assert_eq!(accelerator_key_name(Key::F12).as_deref(), Some("F12"));
        assert_eq!(accelerator_key_name(Key::F24).as_deref(), Some("F24"));
    }

    #[test]
    fn record_click_does_not_toggle_when_logic_ended_recording() {
        // Normal click / keyboard activation with recording state unchanged.
        assert!(record_click_toggles(true, false));
        assert!(!record_click_toggles(false, false));
        // `logic` saved a chord (or Esc/cancel/blur ended recording) this frame:
        // a synthetic click from the still-focused Record button is ignored so
        // the recorder cannot re-arm itself after saving.
        assert!(!record_click_toggles(true, true));
        assert!(!record_click_toggles(false, true));
    }

    #[test]
    fn recorded_accelerator_builds_canonical_chords_including_win() {
        // Modifier order matches core `parse_hotkey`/`to_accelerator`.
        assert_eq!(
            recorded_accelerator("S", true, true, false, false).as_deref(),
            Ok("Ctrl+Alt+S")
        );
        assert_eq!(
            recorded_accelerator("F12", false, false, true, true).as_deref(),
            Ok("Shift+Win+F12")
        );
        // Win alone is a modifier; Win+F12 is a valid chord.
        assert_eq!(
            recorded_accelerator("F12", false, false, false, true).as_deref(),
            Ok("Win+F12")
        );
        // F12 / Shift+F12 are reserved system/Steam shortcuts: a Ctrl/Alt/Win
        // modifier is required (core `parse_hotkey` rejects them too).
        assert!(recorded_accelerator("F12", false, false, false, false).is_err());
        assert!(recorded_accelerator("F12", false, false, true, false).is_err());
        assert_eq!(
            recorded_accelerator("F12", true, false, false, false).as_deref(),
            Ok("Ctrl+F12")
        );
        assert_eq!(
            recorded_accelerator("F12", false, true, false, false).as_deref(),
            Ok("Alt+F12")
        );
        assert_eq!(
            recorded_accelerator("F12", true, false, true, false).as_deref(),
            Ok("Ctrl+Shift+F12")
        );
        // Other function keys need no modifier; bare letters/digits do.
        assert_eq!(
            recorded_accelerator("F1", false, false, false, false).as_deref(),
            Ok("F1")
        );
        assert_eq!(
            recorded_accelerator("F11", false, false, false, false).as_deref(),
            Ok("F11")
        );
        assert_eq!(
            recorded_accelerator("F13", false, false, false, false).as_deref(),
            Ok("F13")
        );
        assert!(recorded_accelerator("S", false, false, false, false).is_err());
        assert_eq!(
            recorded_accelerator("5", true, false, false, false).as_deref(),
            Ok("Ctrl+5")
        );
        // Out-of-range/unknown function names are not treated as F-keys.
        assert!(recorded_accelerator("F25", false, false, false, false).is_err());
        assert!(recorded_accelerator("F0", false, false, false, false).is_err());
    }

    #[test]
    fn accelerator_key_name_rejects_unmapped_keys() {
        // Punctuation, out-of-range function keys and media keys are not
        // valid accelerators in `parse_hotkey`.
        assert_eq!(accelerator_key_name(Key::Comma), None);
        assert_eq!(accelerator_key_name(Key::Slash), None);
        assert_eq!(accelerator_key_name(Key::Minus), None);
        assert_eq!(accelerator_key_name(Key::F25), None);
        assert_eq!(accelerator_key_name(Key::BrowserBack), None);
        assert_eq!(accelerator_key_name(Key::MediaPlayPause), None);
        assert_eq!(accelerator_key_name(Key::ShiftLeft), None);
    }

    // -- Tab::parse/id round-trip -----------------------------------------

    #[test]
    fn tab_ids_round_trip_through_parse() {
        for tab in ALL_TABS {
            assert_eq!(Tab::parse(tab.id()), tab, "round-trip for {tab:?}");
        }
        // Every id is unique.
        for (i, a) in ALL_TABS.iter().enumerate() {
            for b in &ALL_TABS[i + 1..] {
                assert_ne!(a.id(), b.id());
            }
        }
    }

    #[test]
    fn tab_parse_accepts_legacy_alias_and_falls_back_to_scroll() {
        assert_eq!(Tab::parse("game_mode"), Tab::GameMode);
        assert_eq!(Tab::parse("gamemode"), Tab::GameMode);
        assert_eq!(Tab::parse("unknown"), Tab::Scroll);
        assert_eq!(Tab::parse("stats"), Tab::Scroll);
        assert_eq!(Tab::parse(""), Tab::Scroll);
        assert_eq!(Tab::parse("SCROLL"), Tab::Scroll);
    }

    // -- sync state machine helpers ---------------------------------------

    #[test]
    fn client_save_action_debounces_fresh_edits() {
        let now = abs_time(1_000);
        // Fresh edit (<150 ms, no retry deadline): wake when debounce expires.
        assert_eq!(
            client_save_action(now, Some(now - Duration::from_millis(20)), None),
            ClientSaveAction::Wait(Duration::from_millis(130))
        );
        // Mid-debounce (>80 ms from ready): the 80 ms fallback poll wins.
        assert_eq!(
            client_save_action(now, Some(now - Duration::from_millis(100)), None),
            ClientSaveAction::Wait(Duration::from_millis(80))
        );
        // Debounce window just elapsed but no retry pending: save now.
        assert_eq!(
            client_save_action(now, Some(now - Duration::from_millis(150)), None),
            ClientSaveAction::SaveNow
        );
        // Missing dirty timestamp is treated as debounce-ready.
        assert_eq!(
            client_save_action(now, None, None),
            ClientSaveAction::SaveNow
        );
    }

    #[test]
    fn client_save_action_respects_retry_backoff_and_minimum_wait() {
        let now = abs_time(5_000);
        // Failure backoff far in the future wins over the debounce window.
        assert_eq!(
            client_save_action(
                now,
                Some(now - Duration::from_millis(1_000)),
                Some(now + Duration::from_millis(500)),
            ),
            ClientSaveAction::Wait(Duration::from_millis(500))
        );
        // Backoff already elapsed and debounce done: save now.
        assert_eq!(
            client_save_action(
                now,
                Some(now - Duration::from_millis(1_000)),
                Some(now - Duration::from_millis(1)),
            ),
            ClientSaveAction::SaveNow
        );
        // Backoff elapsed while debounce still pending: debounce wait wins.
        assert_eq!(
            client_save_action(
                now,
                Some(now - Duration::from_millis(140)),
                Some(now - Duration::from_millis(10)),
            ),
            ClientSaveAction::Wait(Duration::from_millis(40))
        );
        // Retry deadline 10 ms away: clamp up to the 40 ms minimum repaint wait.
        assert_eq!(
            client_save_action(
                now,
                Some(now - Duration::from_millis(1_000)),
                Some(now + Duration::from_millis(10)),
            ),
            ClientSaveAction::Wait(Duration::from_millis(40))
        );
    }

    #[test]
    fn client_poll_due_uses_220ms_boundary() {
        assert_eq!(CLIENT_POLL_INTERVAL, Duration::from_millis(220));
        let last = abs_time(0);
        assert!(!client_poll_due(last, last));
        assert!(!client_poll_due(last, last + Duration::from_millis(219)));
        assert!(client_poll_due(last, last + Duration::from_millis(220)));
        assert!(client_poll_due(last, last + Duration::from_millis(500)));
    }

    #[test]
    fn sync_timing_constants_match_documented_budgets() {
        assert_eq!(CLIENT_SAVE_LOCK_TIMEOUT, Duration::from_millis(250));
        assert_eq!(CLIENT_SAVE_DEBOUNCE, Duration::from_millis(150));
        assert_eq!(CLIENT_SAVE_MIN_WAIT, Duration::from_millis(40));
    }

    // -- P2-11 write-lock / deferred-success state policy ------------------

    #[test]
    fn edit_policy_never_silently_saves_under_write_lock() {
        // Preview never persists: no dirty state, no locked toast.
        assert_eq!(
            client_edit_policy(false, false, false),
            ClientEditPolicy::PreviewOnly
        );
        assert_eq!(
            client_edit_policy(false, true, true),
            ClientEditPolicy::PreviewOnly
        );
        // Unlocked UI child: normal debounced save.
        assert_eq!(
            client_edit_policy(true, false, false),
            ClientEditPolicy::Save
        );
        // The stale notify flag cannot leak into an unlocked edit.
        assert_eq!(
            client_edit_policy(true, false, true),
            ClientEditPolicy::Save
        );
        // Locked UI child: edits stay pending, first one raises one explicit
        // locked error, later edits in the same episode stay quiet.
        assert_eq!(
            client_edit_policy(true, true, false),
            ClientEditPolicy::SaveLocked { notify: true }
        );
        assert_eq!(
            client_edit_policy(true, true, true),
            ClientEditPolicy::SaveLocked { notify: false }
        );
    }

    #[test]
    fn success_toast_policy_never_confirms_unpersisted_edits() {
        use SuccessToastPlan::*;
        // Preview (`--ui-only`): never persists -> show immediately.
        assert_eq!(plan_success_toast(false, false, false), ShowNow);
        assert_eq!(plan_success_toast(false, true, false), ShowNow);
        assert_eq!(plan_success_toast(false, true, true), ShowNow);
        // UI child with a changed edit pending (locked or not) -> defer until
        // the save commits (or unlock persists/discards it).
        assert_eq!(plan_success_toast(true, true, false), Defer);
        assert_eq!(plan_success_toast(true, true, true), Defer);
        // UI child with no pending save (no-op edit / unchanged re-apply):
        // unlocked shows immediately; write-locked suppresses the toast because
        // nothing will be persisted and no save will ever release it.
        assert_eq!(plan_success_toast(true, false, false), ShowNow);
        assert_eq!(plan_success_toast(true, false, true), SuppressLockedNoop);
    }

    #[test]
    fn save_driver_blocks_all_saves_while_write_locked() {
        let now = abs_time(5_000);
        let elapsed = Some(now - Duration::from_millis(1_000));
        // Preview / clean: no save driver work at all.
        assert_eq!(
            client_save_driver(false, true, false, false, now, elapsed, None),
            ClientSaveDriver::Idle
        );
        assert_eq!(
            client_save_driver(true, false, false, false, now, elapsed, None),
            ClientSaveDriver::Idle
        );
        // Dirty + blocked (write-locked or unlock/reset in flight): never
        // SaveNow/Wait, even when the debounce and retry deadlines have long
        // elapsed — edits stay pending without spinning.
        assert_eq!(
            client_save_driver(true, true, true, false, now, elapsed, None),
            ClientSaveDriver::Blocked
        );
        assert_eq!(
            client_save_driver(
                true,
                true,
                true,
                false,
                now,
                elapsed,
                Some(now - Duration::from_millis(1))
            ),
            ClientSaveDriver::Blocked
        );
        // A background save already in flight always wins: no second writer is
        // started and no frame polling is scheduled (the worker wakes the UI),
        // even if a write lock appeared meanwhile.
        assert_eq!(
            client_save_driver(true, true, false, true, now, elapsed, None),
            ClientSaveDriver::InFlight
        );
        assert_eq!(
            client_save_driver(
                true,
                true,
                true,
                true,
                now,
                elapsed,
                Some(now + Duration::from_millis(500))
            ),
            ClientSaveDriver::InFlight
        );
        // Unlocked + idle worker: original debounce/backoff behavior is preserved
        // and now selects the background save path (`SaveNow` starts the job).
        assert_eq!(
            client_save_driver(true, true, false, false, now, elapsed, None),
            ClientSaveDriver::SaveNow
        );
        assert_eq!(
            client_save_driver(
                true,
                true,
                false,
                false,
                now,
                Some(now - Duration::from_millis(100)),
                None
            ),
            ClientSaveDriver::Wait(Duration::from_millis(80))
        );
        assert_eq!(
            client_save_driver(
                true,
                true,
                false,
                false,
                now,
                elapsed,
                Some(now + Duration::from_millis(500))
            ),
            ClientSaveDriver::Wait(Duration::from_millis(500))
        );
    }

    // -- Saved-outcome state machine (P1-A) ---------------------------------

    /// Faithful simulation of the UI-child save loop for the parts that decide
    /// what happens to a `Saved` outcome: `shared` / `base` / `dirty` plus the
    /// on-disk `latest` and the real `config::merge_settings_diff` the worker
    /// runs under the settings lock. `runtime_toggle` mirrors
    /// `runtime/settings.rs::apply_runtime_enabled` (load latest, overlay
    /// `enabled`, save).
    struct SaveModel {
        shared: AppSettings,
        base: AppSettings,
        disk: AppSettings,
        dirty: bool,
        toasts: PendingSuccessToasts,
    }

    impl SaveModel {
        fn new(disk: AppSettings) -> Self {
            Self {
                shared: disk.clone(),
                base: disk.clone(),
                disk,
                dirty: false,
                toasts: PendingSuccessToasts::default(),
            }
        }

        /// One UI edit (`patch`): mutate shared, sanitize, mark dirty and queue
        /// the action's success toast (deferred while dirty).
        fn edit(&mut self, f: impl FnOnce(&mut AppSettings)) {
            f(&mut self.shared);
            self.shared.sanitize();
            self.dirty = true;
            assert!(!self.toasts.push(true, "action ok"));
        }

        fn runtime_toggle(&mut self, enabled: bool) {
            let mut latest = self.disk.clone();
            latest.enabled = enabled;
            self.disk = latest;
        }

        /// Run one save job + its `apply_save_outcome` on the frame thread.
        /// Returns `true` when the outcome committed (Adopt), `false` when it
        /// replayed newer edits and kept the state dirty.
        fn save_once(&mut self) -> bool {
            let edited = self.shared.clone();
            self.save_with_snapshot(edited)
        }

        /// Same as [`Self::save_once`], but with the `edited` snapshot the job
        /// was started from (may differ from `shared` when edits arrived while
        /// the job was in flight).
        fn save_with_snapshot(&mut self, edited: AppSettings) -> bool {
            let saved = crate::config::merge_settings_diff(&self.base, &edited, &self.disk);
            self.disk = saved.clone();
            let en = crate::i18n::I18n::new("en");
            match save_commit_plan(&edited, &saved, &self.shared) {
                SaveCommitPlan::Adopt { settings } => {
                    self.shared = settings.clone();
                    self.base = settings;
                    self.dirty = false;
                    assert!(
                        !self.toasts.settle(true, &en).is_empty(),
                        "queued success toasts release on Adopt"
                    );
                    true
                }
                SaveCommitPlan::Replay { settings } => {
                    self.shared = settings;
                    self.base = saved;
                    self.dirty = true;
                    assert!(self.toasts.settle(false, &en).is_empty());
                    false
                }
            }
        }

        /// `flush_client_save_before_exit`: up to 3 synchronous attempts.
        fn close_flush(&mut self) -> bool {
            for _ in 0..3 {
                if !self.dirty || self.save_once() {
                    return !self.dirty;
                }
            }
            !self.dirty
        }
    }

    fn settings_with(enabled: bool, step: f64) -> AppSettings {
        AppSettings {
            enabled,
            step_size_px: step,
            ..AppSettings::default()
        }
    }

    /// P1-A: an edit pending while the runtime's tray/hotkey toggle writes
    /// `enabled=false` must not revert the toggle on the follow-up save. The
    /// merged snapshot is adopted verbatim; the stale in-memory `enabled` is
    /// not treated as a UI edit.
    #[test]
    fn saved_outcome_adopts_merged_runtime_toggle_instead_of_reverting_it() {
        let mut m = SaveModel::new(settings_with(true, 40.0));
        m.edit(|s| s.step_size_px = 50.0);
        m.runtime_toggle(false);
        // `poll_client_files` skips the runtime write while dirty: shared is stale.
        assert!(m.shared.enabled);
        assert!(m.save_once(), "merged snapshot adopted; no follow-up save");
        assert!(!m.disk.enabled, "runtime toggle preserved on disk");
        assert_eq!(m.disk.step_size_px, 50.0);
        assert!(
            !m.shared.enabled,
            "in-memory state adopted the merged value"
        );
        assert!(!m.dirty);
        // A further (no-op) save must not bring the toggle back.
        m.shared.sanitize();
        assert!(!m.dirty);
    }

    /// P1-A: a genuine newer edit is replayed onto the merged snapshot
    /// (`diff(edited → current)` only), so the runtime toggle survives the
    /// follow-up save while the newer edit is persisted.
    #[test]
    fn saved_outcome_replays_newer_local_edits_onto_the_merged_snapshot() {
        let mut m = SaveModel::new(settings_with(true, 40.0));
        m.edit(|s| s.step_size_px = 50.0);
        let first_snapshot = m.shared.clone(); // snapshot the first save job took
        m.runtime_toggle(false);
        m.edit(|s| s.step_size_px = 60.0); // newer edit while the save is in flight
        assert!(
            !m.save_with_snapshot(first_snapshot),
            "Replay: newer edits need a follow-up save"
        );
        // First save wrote the snapshot edit merged with the runtime toggle.
        assert_eq!(m.disk.step_size_px, 50.0);
        assert!(!m.disk.enabled);
        // In-memory: newer edit + the merged runtime toggle (not the stale true).
        assert_eq!(m.shared.step_size_px, 60.0);
        assert!(!m.shared.enabled);
        assert!(m.dirty);
        assert!(m.save_once());
        assert!(!m.disk.enabled, "follow-up save must not revert enabled");
        assert_eq!(m.disk.step_size_px, 60.0);
        assert!(!m.dirty);
    }

    /// P1-A: write-lock repair — a clean settings file restored while the UI
    /// holds pending edits (and `shared`/`base` still hold the old defaults)
    /// keeps the restored fields; only the pending edit is applied on top.
    #[test]
    fn saved_outcome_preserves_repaired_settings_file_with_pending_edits() {
        let mut m = SaveModel::new(settings_with(true, 40.0));
        m.edit(|s| s.step_size_px = 50.0);
        // User replaces the locked file with a clean backup; the clean-again
        // poll branch clears write_lock but does NOT reload shared/base.
        let restored = AppSettings {
            enabled: false,
            step_size_px: 120.0,
            language: "zh".to_owned(),
            theme: Theme::Dark,
            ..AppSettings::default()
        };
        m.disk = restored;
        assert!(m.save_once(), "merged snapshot adopted");
        assert_eq!(m.disk.step_size_px, 50.0, "pending edit applied");
        assert!(!m.disk.enabled, "restored enabled kept");
        assert_eq!(m.disk.language, "zh", "restored language kept");
        assert_eq!(m.disk.theme, Theme::Dark, "restored theme kept");
        assert_eq!(m.shared.language, "zh");
    }

    /// P1-A: the close path (`flush_client_save_before_exit`) runs the same
    /// decision; a pending edit + concurrent runtime toggle must keep the
    /// toggle when the window closes.
    #[test]
    fn close_flush_preserves_runtime_toggle_during_pending_edit() {
        let mut m = SaveModel::new(settings_with(true, 40.0));
        m.edit(|s| s.step_size_px = 50.0);
        m.runtime_toggle(false);
        assert!(m.close_flush(), "close retry loop converges");
        assert!(!m.disk.enabled, "runtime toggle survives the close flush");
        assert_eq!(m.disk.step_size_px, 50.0);
        assert!(!m.dirty);
    }

    /// A newer edit that already matches the merged snapshot (`theme=Dark`
    /// pulled from disk and also set locally) needs no extra save: adopt.
    #[test]
    fn save_commit_plan_adopts_when_replayed_edits_match_the_saved_snapshot() {
        let mut edited = settings_with(true, 50.0);
        edited.theme = Theme::System;
        let mut saved = edited.clone();
        saved.theme = Theme::Dark;
        let mut current = edited.clone();
        current.theme = Theme::Dark;
        assert_eq!(
            save_commit_plan(&edited, &saved, &current),
            SaveCommitPlan::Adopt {
                settings: saved.clone()
            }
        );
    }

    /// Replay carries only the local diff: non-UI fields merged into `saved`
    /// keep the merged value.
    #[test]
    fn save_commit_plan_replays_only_local_fields_onto_saved() {
        let edited = settings_with(true, 50.0);
        let mut saved = edited.clone();
        saved.enabled = false; // merged runtime toggle
        let mut current = edited.clone();
        current.step_size_px = 60.0; // newer local edit
        match save_commit_plan(&edited, &saved, &current) {
            SaveCommitPlan::Replay { settings } => {
                assert!(!settings.enabled, "merged non-UI field kept");
                assert_eq!(settings.step_size_px, 60.0, "local edit replayed");
            }
            other => panic!("expected Replay, got {other:?}"),
        }
    }

    /// The background unlock/reset worker is only used by the UI child. In
    /// `--ui-only` preview mode unlock/reset are in-memory only (no settings
    /// lock, no writes to settings.json).
    #[test]
    fn preview_unlock_and_reset_never_touch_storage() {
        assert_eq!(unlock_storage_plan(false), UnlockStoragePlan::InMemoryOnly);
        assert_eq!(
            unlock_storage_plan(true),
            UnlockStoragePlan::BackgroundWorker
        );

        // Reset snapshot: built-in defaults, language preserved, onboarding
        // marked complete (so resetting never re-opens the wizard).
        let snap = reset_defaults_snapshot("zh", 1_234_567);
        assert_eq!(snap.language, "zh");
        assert_eq!(snap.onboarding_completed_at, Some(1_234_567));
        let defaults = AppSettings::default();
        assert_eq!(snap.enabled, defaults.enabled);
        assert_eq!(snap.step_size_px, defaults.step_size_px);
        assert_eq!(snap.easing_mode, defaults.easing_mode);
        assert_eq!(snap.hotkey_accelerator, defaults.hotkey_accelerator);
        // An empty language is kept as-is (I18n::normalize_locale falls back to
        // English at render time); the timestamp is always set.
        let snap_empty = reset_defaults_snapshot("", 42);
        assert_eq!(snap_empty.language, "");
        assert_eq!(snap_empty.onboarding_completed_at, Some(42));
    }

    /// P2-10 residual: importing a backup that predates onboarding completion
    /// (`onboarding_completed_at = None`) must not re-open the wizard in an app
    /// that already completed it; an imported timestamp wins; two `None`s stay
    /// `None`.
    #[test]
    fn import_preserves_current_onboarding_completion() {
        assert_eq!(onboarding_after_import(Some(100), None), Some(100));
        assert_eq!(onboarding_after_import(Some(100), Some(200)), Some(200));
        assert_eq!(onboarding_after_import(None, Some(200)), Some(200));
        assert_eq!(onboarding_after_import(None, None), None);

        let backup = AppSettings {
            step_size_px: 333.0,
            onboarding_completed_at: None,
            language: "de".to_owned(),
            ..AppSettings::default()
        };
        let merged = settings_after_import(backup.clone(), Some(999));
        assert_eq!(merged.onboarding_completed_at, Some(999));
        assert_eq!(merged.step_size_px, 333.0, "other imported fields applied");
        assert_eq!(merged.language, "de", "imported language applied");

        let mut completed_backup = backup.clone();
        completed_backup.onboarding_completed_at = Some(555);
        let merged = settings_after_import(completed_backup, Some(999));
        assert_eq!(merged.onboarding_completed_at, Some(555));

        let merged = settings_after_import(backup, None);
        assert_eq!(merged.onboarding_completed_at, None);
    }

    #[test]
    fn clean_unlock_keeps_pending_edits_instead_of_discarding_them() {
        // "Keep current & unlock" with edits queued behind the lock must persist
        // them (merge+save) rather than adopting disk and dropping them.
        assert_eq!(
            clean_unlock_action(true, true),
            CleanUnlockAction::SavePendingEdits
        );
        // No pending edits: adopt the clean disk state as before.
        assert_eq!(
            clean_unlock_action(true, false),
            CleanUnlockAction::AdoptDisk
        );
        // Preview never writes; its edits are not persisted by unlock.
        assert_eq!(
            clean_unlock_action(false, true),
            CleanUnlockAction::AdoptDisk
        );
        assert_eq!(
            clean_unlock_action(false, false),
            CleanUnlockAction::AdoptDisk
        );
    }

    #[test]
    fn pending_success_toasts_release_only_on_commit() {
        let mut q = PendingSuccessToasts::default();
        let en = crate::i18n::I18n::new("en");
        // Preview shows immediately and never queues.
        assert!(q.push(false, "Profile saved"));
        assert!(q.is_empty());
        // UI child queues; nothing is released while the save fails or is locked.
        assert!(!q.push(true, "Profile saved"));
        assert!(!q.push(true, "Assigned to app"));
        assert_eq!(q.len(), 2);
        assert!(q.settle(false, &en).is_empty());
        assert_eq!(q.len(), 2, "locked/failed save must keep queued toasts");
        // A later commit releases them in order.
        assert_eq!(
            q.settle(true, &en),
            vec!["Profile saved".to_owned(), "Assigned to app".to_owned()]
        );
        assert!(q.is_empty());
        // Queued toasts survive until the retry commits; clearing drops them
        // (used when pending edits are discarded, e.g. reset-to-defaults).
        assert!(!q.push(true, "Settings imported"));
        assert!(q.settle(false, &en).is_empty());
        q.clear();
        assert!(q.is_empty());
        // Consecutive duplicates collapse (two generic "Saved" in one debounce).
        assert!(!q.push(true, "Saved"));
        assert!(!q.push(true, "Saved"));
        assert_eq!(q.len(), 1);
        // Non-consecutive repeat is kept, and the queue is bounded (oldest out).
        assert!(!q.push(true, "Profile saved"));
        assert!(!q.push(true, "Saved"));
        assert!(!q.push(true, "Profile saved"));
        assert!(!q.push(true, "Saved"));
        assert_eq!(q.len(), PendingSuccessToasts::MAX);
        assert_eq!(
            q.settle(true, &en),
            vec![
                "Profile saved".to_owned(),
                "Saved".to_owned(),
                "Profile saved".to_owned(),
                "Saved".to_owned()
            ]
        );
    }

    /// Keyed queued toasts are rendered when the save commits, so a language
    /// switch while the edit was pending (write-lock / retry backoff) shows the
    /// released toast in the new language; plain-text entries stay as queued.
    #[test]
    fn pending_success_toasts_render_keys_in_the_language_of_the_commit() {
        let mut q = PendingSuccessToasts::default();
        let en = crate::i18n::I18n::new("en");
        let zh = crate::i18n::I18n::new("zh");
        assert!(!q.push_key(true, "native.saved"));
        assert!(!q.push_tf(true, "profiles.deleted", &[("name", "Fast")]));
        // Duplicate keyed entries collapse like text ones; a changed arg does not.
        assert!(!q.push_tf(true, "profiles.deleted", &[("name", "Fast")]));
        assert!(!q.push(true, "plain text"));
        assert!(!q.push_tf(true, "profiles.deleted", &[("name", "Slow")]));
        assert_eq!(q.len(), 4);
        // Nothing is rendered/consumed while the save is not committed.
        assert!(q.settle(false, &zh).is_empty());
        assert_eq!(q.len(), 4);
        // Commit after a language switch: keyed entries render in Chinese (no
        // literal `{{name}}`), plain text is passed through unchanged.
        let released = q.settle(true, &zh);
        assert_eq!(
            released,
            vec![
                zh.t("native.saved"),
                zh.tf("profiles.deleted", &[("name", "Fast")]),
                "plain text".to_owned(),
                zh.tf("profiles.deleted", &[("name", "Slow")]),
            ]
        );
        assert!(!released.iter().any(|t| t.contains("{{")), "{released:?}");
        // Preview mode still reports "show immediately" and never queues.
        assert!(q.push_key(false, "native.saved"));
        assert!(q.push_tf(false, "profiles.deleted", &[("name", "Fast")]));
        assert!(q.is_empty());
        // English rendering for comparison.
        assert!(!q.push_key(true, "native.saved"));
        assert_eq!(q.settle(true, &en), vec![en.t("native.saved")]);
    }

    #[test]
    #[allow(
        clippy::assertions_on_constants,
        reason = "asserts the compile-time backup import size cap stays within its safety bound"
    )]
    fn backup_import_size_cap_is_enforced_before_reading() {
        assert!(backup_import_size_error(0).is_ok());
        assert!(backup_import_size_error(MAX_BACKUP_IMPORT_BYTES).is_ok());
        let too_big = backup_import_size_error(MAX_BACKUP_IMPORT_BYTES + 1).unwrap_err();
        assert!(too_big.contains("too large"), "{too_big}");
        // Bound must stay small enough that a frame-thread read cannot OOM the
        // UI (a settings backup is tens of KB; limit is a safety cap, not a quota).
        assert!(MAX_BACKUP_IMPORT_BYTES <= 8 * 1024 * 1024);
        // Path validation rejects a directory and a missing file without reading.
        let dir = std::env::temp_dir();
        let err = validate_backup_import_path(&dir).unwrap_err();
        assert!(err.contains("not a regular file"), "{err}");
        let missing = dir.join(format!(
            "smoothscroll-no-such-backup-{}.json",
            std::process::id()
        ));
        assert!(validate_backup_import_path(&missing).is_err());
    }

    #[test]
    fn ui_request_label_covers_both_requests() {
        assert_eq!(ui_request_label(&UiRequest::ShowSettings), "settings");
        assert_eq!(
            ui_request_label(&UiRequest::ShowTray {
                cursor: (10, 20),
                work: (0, 0, 1920, 1080),
                dpi: 96,
            }),
            "tray"
        );
    }

    #[test]
    fn ui_request_file_round_trips_through_memory_and_json() {
        let settings = UiRequestFile::from_request(&UiRequest::ShowSettings);
        assert_eq!(
            serde_json::to_value(&settings).unwrap(),
            serde_json::json!({ "kind": "settings" })
        );
        assert!(matches!(settings.into_request(), UiRequest::ShowSettings));

        let tray = UiRequestFile::from_request(&UiRequest::ShowTray {
            cursor: (11, 22),
            work: (1, 2, 3, 4),
            dpi: 144,
        });
        let json = serde_json::to_string(&tray).unwrap();
        let back: UiRequestFile = serde_json::from_str(&json).unwrap();
        match back.into_request() {
            UiRequest::ShowTray { cursor, work, dpi } => {
                assert_eq!((cursor, work, dpi), ((11, 22), (1, 2, 3, 4), 144));
            }
            UiRequest::ShowSettings => panic!("tray request decoded as settings"),
        }
    }

    #[test]
    fn ui_request_file_write_and_read_round_trip() {
        let path = std::env::temp_dir().join(format!(
            "smoothscroll-ui-request-{}-{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let request = UiRequestFile::from_request(&UiRequest::ShowSettings);
        assert!(request.write(&path));
        let read = UiRequestFile::read(&path).expect("written request readable");
        assert!(matches!(read.into_request(), UiRequest::ShowSettings));
        let raw = std::fs::read_to_string(&path).expect("read request file");
        let parsed: UiRequestFile = serde_json::from_str(&raw).expect("parse request file");
        assert!(matches!(parsed.into_request(), UiRequest::ShowSettings));
        let _ = std::fs::remove_file(&path);
    }

    // -- A/B demo simulation ----------------------------------------------

    #[test]
    fn demo_scenario_events_are_monotonic_and_deterministic() {
        let single = DemoScenario::Single.events();
        assert_eq!(single, vec![(0.0, -120.0)]);
        let rolling = DemoScenario::Rolling.events();
        assert_eq!(rolling.len(), 12);
        assert!(rolling.windows(2).all(|w| w[1].0 > w[0].0));
        assert!(rolling.iter().all(|(_, d)| *d == -120.0));
        let flick = DemoScenario::Flick.events();
        assert_eq!(
            flick,
            vec![
                (0.0, -120.0),
                (60.0, -120.0),
                (100.0, -120.0),
                (120.0, -120.0)
            ]
        );
        let reversal = DemoScenario::Reversal.events();
        assert_eq!(reversal.len(), 10);
        assert!(reversal[..5].iter().all(|(_, d)| *d < 0.0));
        assert!(reversal[5..].iter().all(|(_, d)| *d > 0.0));
        assert!(reversal.windows(2).all(|w| w[1].0 > w[0].0));
        assert_eq!(
            DemoScenario::ALL.map(|s| s.key()),
            ["demo_single", "demo_rolling", "demo_reversal", "demo_flick"]
        );
    }

    #[test]
    fn simulate_is_deterministic_and_series_is_consistent() {
        let settings = AppSettings::default();
        for scenario in DemoScenario::ALL {
            for reference in [true, false] {
                let a = simulate(&settings, scenario, reference, true);
                let b = simulate(&settings, scenario, reference, true);
                assert_eq!(a, b, "simulation must be deterministic ({scenario:?})");
                assert!(!a.series.is_empty());
                assert!(a.n_rows > 0);
                assert!(
                    a.series.windows(2).all(|w| w[1].0 > w[0].0),
                    "series time must strictly increase"
                );
                assert!((a.series[0].0 - 1000.0 / 120.0).abs() < 1e-9);
                assert!((a.total - a.series.last().unwrap().1).abs() < 1e-9);
                assert!(a.settle_ms <= a.series.last().unwrap().0 + 1e-9);
                // first_output is the first non-zero emitted tick delta.
                let mut first_nonzero = None;
                let mut prev = 0.0;
                for (_, value) in &a.series {
                    let delta = value - prev;
                    if delta != 0.0 {
                        first_nonzero = Some(delta.round() as i32);
                        break;
                    }
                    prev = *value;
                }
                assert_eq!(a.first_output, first_nonzero);
                // Every demo starts with a downward notch.
                assert!(a.first_output.is_some_and(|d| d < 0));
            }
        }
    }

    #[test]
    fn simulate_reference_and_advanced_paths_differ() {
        let settings = AppSettings::default();
        for scenario in DemoScenario::ALL {
            let reference = simulate(&settings, scenario, true, true);
            let advanced = simulate(&settings, scenario, false, true);
            let basic = simulate(&settings, scenario, false, false);
            assert!(reference.total.abs() > 0.0);
            assert!(advanced.total.abs() > 0.0);
            assert!(basic.total.abs() > 0.0);
            // Reference resets motion options to legacy; the advanced path keeps
            // the settings' V3 physics, so their series must not be identical.
            assert_ne!(
                reference.series, advanced.series,
                "reference and advanced must use different engine paths ({scenario:?})"
            );
        }
    }

    #[test]
    fn simulate_rolling_scrolls_further_than_single_notch() {
        let settings = AppSettings::default();
        for reference in [true, false] {
            let single = simulate(&settings, DemoScenario::Single, reference, true);
            let rolling = simulate(&settings, DemoScenario::Rolling, reference, true);
            assert!(
                rolling.total.abs() > single.total.abs(),
                "12 rolling notches must travel further than one (reference={reference})"
            );
            assert!(rolling.settle_ms > single.settle_ms);
        }
    }

    #[test]
    fn simulate_ignores_disabled_setting() {
        let settings = AppSettings {
            enabled: false,
            ..AppSettings::default()
        };
        let reference = simulate(&settings, DemoScenario::Single, true, true);
        let advanced = simulate(&settings, DemoScenario::Single, false, true);
        assert!(reference.total.abs() > 0.0);
        assert!(advanced.total.abs() > 0.0);
    }

    fn settings_with_anim(animation_time_ms: f64) -> AppSettings {
        AppSettings {
            animation_time_ms,
            ..AppSettings::default()
        }
    }

    #[test]
    fn ab_state_sync_caches_until_inputs_change() {
        let settings = AppSettings::default();
        let mut ab = AbState::new();
        assert_eq!(ab.scenario, DemoScenario::Rolling);
        assert!(ab.include_advanced);
        assert!(!ab.playing);
        assert!(ab.a.is_none() && ab.b.is_none());
        assert_eq!(ab.duration_ms, 1000.0);
        assert!(ab.needs_sync(&settings), "first sync is always pending");

        ab.sync(&settings);
        let a = ab.a.clone().expect("A simulated");
        let b = ab.b.clone().expect("B simulated");
        let expected_duration = a.settle_ms.max(b.settle_ms).max(300.0) + 120.0;
        assert!((ab.duration_ms - expected_duration).abs() < 1e-9);
        assert!(!ab.playing);
        assert!(ab.started.is_none());
        assert!(!ab.needs_sync(&settings));
        let last_resim = ab.last_resim;
        assert!(last_resim.is_some());

        // Same inputs: cached result is kept (playback state is preserved).
        ab.play();
        assert!(ab.playing);
        ab.sync(&settings);
        assert!(ab.playing);
        assert_eq!(
            ab.last_resim, last_resim,
            "unchanged inputs must not resimulate"
        );
        assert_eq!(ab.a.as_ref(), Some(&a));
        assert_eq!(ab.b.as_ref(), Some(&b));

        // Changing the scenario invalidates the cache and stops playback.
        ab.scenario = DemoScenario::Single;
        assert!(
            ab.needs_sync(&settings),
            "scenario change invalidates the cache"
        );
        ab.sync(&settings);
        assert!(!ab.playing);
        assert!(ab.started.is_none());
        assert!(!ab.needs_sync(&settings));
        let single_a = ab.a.clone().expect("A resimulated");
        assert_ne!(single_a.series, a.series);
    }

    #[test]
    fn ab_state_include_advanced_toggle_resimulates() {
        let settings = AppSettings::default();
        let mut ab = AbState::new();
        ab.sync(&settings);
        let advanced_b = ab.b.clone().expect("B simulated");
        ab.include_advanced = false;
        ab.sync(&settings);
        let basic_b = ab.b.clone().expect("B resimulated");
        // Disabling advanced options forces legacy precision / no detent cadence.
        assert!(!basic_b.series.is_empty());
        assert!(advanced_b.total.abs() > 0.0);
        assert!(basic_b.total.abs() > 0.0);
        assert_ne!(advanced_b, basic_b);
    }

    #[test]
    fn ab_state_unchanged_settings_skip_resimulation() {
        let settings = AppSettings::default();
        let t0 = abs_time(1_000);
        let mut ab = AbState::new();

        // Before the first sync every input set is pending, and the first sync
        // resimulates immediately even though there is no coalescing clock yet.
        assert!(ab.needs_sync(&settings));
        assert_eq!(ab.coalesce_delay_at(t0), Duration::ZERO);
        ab.sync_at(&settings, t0);
        let a = ab.a.clone().expect("A simulated");
        let b = ab.b.clone().expect("B simulated");
        assert_eq!(ab.last_resim, Some(t0));
        assert!(!ab.needs_sync(&settings));

        // Same inputs on a much later frame: no resimulation, playback kept.
        ab.play();
        assert!(ab.playing);
        ab.sync_at(&settings, t0 + Duration::from_secs(5));
        assert!(ab.playing);
        assert_eq!(
            ab.last_resim,
            Some(t0),
            "unchanged inputs must not resimulate"
        );
        assert_eq!(ab.a.as_ref(), Some(&a));
        assert_eq!(ab.b.as_ref(), Some(&b));
        assert!(!ab.needs_sync(&settings));
    }

    #[test]
    fn ab_state_changed_settings_mark_pending_and_resimulate() {
        let settings = AppSettings::default();
        let changed = settings_with_anim(600.0);
        let t0 = abs_time(2_000);
        let mut ab = AbState::new();
        ab.sync_at(&settings, t0);
        let first_a = ab.a.clone().expect("A simulated");

        // A settings-only change is visible to `needs_sync` immediately, and
        // the next sync past the coalescing window resimulates with it.
        assert!(ab.needs_sync(&changed));
        let t1 = t0 + AB_SETTINGS_COALESCE;
        assert_eq!(ab.coalesce_delay_at(t1), Duration::ZERO);
        ab.sync_at(&changed, t1);
        assert!(!ab.needs_sync(&changed));
        assert_eq!(ab.last_resim, Some(t1));
        let a = ab.a.as_ref().expect("A resimulated");
        let b = ab.b.as_ref().expect("B resimulated");
        assert_ne!(a, &first_a, "changed settings must change A's simulation");
        assert_eq!(a, &simulate(&changed, DemoScenario::Rolling, true, true));
        assert_eq!(b, &simulate(&changed, DemoScenario::Rolling, false, true));
    }

    #[test]
    fn ab_state_coalesces_rapid_settings_changes_while_idle() {
        assert_eq!(AB_SETTINGS_COALESCE, Duration::from_millis(80));
        let settings = AppSettings::default();
        let t0 = abs_time(3_000);
        let mut ab = AbState::new();
        ab.sync_at(&settings, t0);
        let first_a = ab.a.clone().expect("A simulated");
        let first_b = ab.b.clone().expect("B simulated");

        // Slider tick 10 ms after the last resimulation: inside the window, so
        // the cached results stay and the new inputs remain pending.
        let v1 = settings_with_anim(360.0);
        let t1 = t0 + Duration::from_millis(10);
        assert!(ab.needs_sync(&v1));
        ab.sync_at(&v1, t1);
        assert!(
            ab.needs_sync(&v1),
            "settings-only change inside the window stays pending"
        );
        assert_eq!(ab.a.as_ref(), Some(&first_a));
        assert_eq!(ab.b.as_ref(), Some(&first_b));
        assert_eq!(ab.last_resim, Some(t0));
        assert_eq!(ab.coalesce_delay_at(t1), Duration::from_millis(70));

        // More slider ticks inside the window: still throttled, remaining wait
        // shrinks, and the newest value is the one that will be rendered.
        let v2 = settings_with_anim(420.0);
        for ms in [20u64, 40, 60, 79] {
            let now = t0 + Duration::from_millis(ms);
            ab.sync_at(&v2, now);
            assert!(ab.needs_sync(&v2), "still pending at {ms} ms");
            assert_eq!(ab.a.as_ref(), Some(&first_a), "no resim at {ms} ms");
            assert_eq!(ab.coalesce_delay_at(now), Duration::from_millis(80 - ms));
        }

        // Once the window elapses the newest settings are simulated exactly.
        let t_done = t0 + AB_SETTINGS_COALESCE;
        assert_eq!(ab.coalesce_delay_at(t_done), Duration::ZERO);
        ab.sync_at(&v2, t_done);
        assert!(!ab.needs_sync(&v2));
        assert_eq!(ab.last_resim, Some(t_done));
        let a = ab.a.as_ref().expect("A resimulated");
        assert_ne!(a, &first_a);
        assert_eq!(a, &simulate(&v2, DemoScenario::Rolling, true, true));
        assert_eq!(
            ab.b.as_ref(),
            Some(&simulate(&v2, DemoScenario::Rolling, false, true))
        );
    }

    #[test]
    fn ab_state_sync_now_flushes_pending_drag_edit() {
        let settings = AppSettings::default();
        let changed = settings_with_anim(600.0);
        let t0 = abs_time(0);
        let mut ab = AbState::new();
        ab.sync_at(&settings, t0);
        let first_a = ab.a.clone().expect("A simulated");

        // A slider tick right after the resim is throttled...
        ab.sync_at(&changed, t0 + Duration::from_millis(10));
        assert!(ab.needs_sync(&changed));
        assert_eq!(ab.a.as_ref(), Some(&first_a));

        // ...but Play flushes it immediately, so playback starts from the
        // values currently shown instead of being stopped on the next frame.
        ab.sync_now(&changed);
        assert!(!ab.needs_sync(&changed));
        assert!(ab.last_resim.is_some());
        assert_eq!(
            ab.a.as_ref(),
            Some(&simulate(&changed, DemoScenario::Rolling, true, true))
        );
        ab.play();
        assert!(ab.playing);
        ab.sync(&changed);
        assert!(ab.playing, "playback survives an unchanged-settings sync");
    }

    #[test]
    fn ab_state_structural_and_playing_changes_bypass_coalesce() {
        let settings = AppSettings::default();
        let changed = settings_with_anim(600.0);
        let changed_again = settings_with_anim(700.0);
        let t0 = abs_time(4_000);
        let mut ab = AbState::new();
        ab.sync_at(&settings, t0);
        let first_a = ab.a.clone().expect("A simulated");

        // A settings-only change 2 ms after the resim is throttled...
        let t_pending = t0 + Duration::from_millis(2);
        ab.sync_at(&changed, t_pending);
        assert!(ab.needs_sync(&changed));
        assert_eq!(ab.a.as_ref(), Some(&first_a));
        assert_eq!(ab.coalesce_delay_at(t_pending), Duration::from_millis(78));

        // ...but a scenario change during the window resimulates immediately
        // with the pending settings applied.
        let t1 = t0 + Duration::from_millis(5);
        ab.scenario = DemoScenario::Single;
        assert!(ab.needs_sync(&changed));
        assert_eq!(ab.coalesce_delay_at(t1), Duration::ZERO);
        ab.sync_at(&changed, t1);
        assert!(!ab.needs_sync(&changed));
        assert_eq!(ab.last_resim, Some(t1));
        assert_eq!(
            ab.a.as_ref(),
            Some(&simulate(&changed, DemoScenario::Single, true, true))
        );
        assert_eq!(
            ab.b.as_ref(),
            Some(&simulate(&changed, DemoScenario::Single, false, true))
        );

        // Toggling the advanced options also bypasses the window.
        let t2 = t1 + Duration::from_millis(5);
        ab.include_advanced = false;
        assert!(ab.needs_sync(&changed));
        assert_eq!(ab.coalesce_delay_at(t2), Duration::ZERO);
        ab.sync_at(&changed, t2);
        assert!(!ab.needs_sync(&changed));
        assert_eq!(ab.last_resim, Some(t2));
        assert_eq!(
            ab.b.as_ref(),
            Some(&simulate(&changed, DemoScenario::Single, false, false))
        );

        // A settings change while the preview is playing is immediate too and
        // resets playback, matching the historical settings-change behavior.
        let t3 = t2 + Duration::from_millis(5);
        ab.play();
        assert!(ab.playing);
        assert!(ab.needs_sync(&changed_again));
        assert_eq!(ab.coalesce_delay_at(t3), Duration::ZERO);
        ab.sync_at(&changed_again, t3);
        assert!(!ab.needs_sync(&changed_again));
        assert!(!ab.playing);
        assert!(ab.started.is_none());
        assert_eq!(ab.last_resim, Some(t3));
        assert_eq!(
            ab.a.as_ref(),
            Some(&simulate(&changed_again, DemoScenario::Single, true, false))
        );
    }

    #[test]
    fn ab_state_playhead_clamps_and_stops_at_duration() {
        let mut ab = AbState::new();
        // Idle state always reads position 0 and not playing.
        assert_eq!(ab.playhead(), (0.0, false));
        assert_eq!(ab.playhead_at(50.0), (0.0, false));

        ab.duration_ms = 500.0;
        ab.play();
        assert_eq!(ab.playhead_at(0.0), (0.0, true));
        assert_eq!(ab.playhead_at(250.0), (250.0, true));
        assert!(ab.playing);
        // Reaching or exceeding the duration clamps to the end and stops.
        assert_eq!(ab.playhead_at(500.0), (500.0, false));
        assert!(!ab.playing);
        // Once stopped, later reads report position 0.
        assert_eq!(ab.playhead_at(600.0), (0.0, false));

        // reset() clears playback without touching the cached results.
        ab.play();
        ab.reset();
        assert!(!ab.playing);
        assert!(ab.started.is_none());
        assert_eq!(ab.playhead(), (0.0, false));
    }

    #[test]
    fn ab_value_at_interpolates_and_clamps() {
        let sim = SimResult {
            series: vec![(10.0, 0.0), (110.0, 10.0), (210.0, 10.0)],
            total: 10.0,
            first_output: Some(1),
            settle_ms: 210.0,
            n_rows: 3,
        };
        // Empty series reads zero.
        assert_eq!(AbState::value_at(&SimResult::default(), 50.0), 0.0);
        // Before the first sample clamps to the first value.
        assert_eq!(AbState::value_at(&sim, 0.0), 0.0);
        assert_eq!(AbState::value_at(&sim, 10.0), 0.0);
        // Linear interpolation between samples.
        assert!((AbState::value_at(&sim, 60.0) - 5.0).abs() < 1e-9);
        assert_eq!(AbState::value_at(&sim, 110.0), 10.0);
        // After the last sample clamps to the final value.
        assert_eq!(AbState::value_at(&sim, 5_000.0), 10.0);

        // Duplicate timestamps take the later sample instead of dividing by 0.
        let flat = SimResult {
            series: vec![(0.0, 1.0), (50.0, 2.0), (50.0, 9.0), (100.0, 9.0)],
            ..SimResult::default()
        };
        assert_eq!(AbState::value_at(&flat, 50.0), 9.0);
    }

    // -- cached system enumerations ----------------------------------------

    #[test]
    fn refresh_due_handles_first_load_ttl_boundary_and_clock_skew() {
        let t0 = abs_time(0);
        let ttl = Duration::from_secs(10);
        // Never loaded is always due.
        assert!(refresh_due(None, t0, ttl));
        // Just under / exactly at the TTL boundary.
        assert!(!refresh_due(
            Some(t0),
            t0 + ttl - Duration::from_nanos(1),
            ttl
        ));
        assert!(refresh_due(Some(t0), t0 + ttl, ttl));
        assert!(refresh_due(
            Some(t0),
            t0 + ttl + Duration::from_secs(1),
            ttl
        ));
        // A clock that appears to move backwards must not trigger per-frame
        // refreshes (saturating subtraction => zero elapsed).
        assert!(!refresh_due(Some(t0), t0 - Duration::from_secs(1), ttl));
    }

    #[test]
    fn refresh_state_runs_one_worker_at_a_time_until_ttl_expires() {
        let t0 = abs_time(0);
        let ttl = Duration::from_secs(10);
        let mut st = RefreshState::default();
        assert!(!st.is_refreshing());
        assert!(st.should_start(t0, ttl), "first call must start a worker");
        let g1 = st.begin(t0);
        assert!(st.is_refreshing());
        assert!(!st.should_start(t0, ttl), "no duplicate while in flight");
        assert!(
            !st.should_start(t0 + Duration::from_secs(30), ttl),
            "still no duplicate while in flight, even past the TTL"
        );
        // Completion clears in-flight and stamps the load time.
        let loaded = t0 + Duration::from_millis(120);
        assert!(st.finish(g1, loaded));
        assert!(!st.is_refreshing());
        assert_eq!(st.loaded_at, Some(loaded));
        // Within TTL: hit, no worker.
        assert!(!st.should_start(loaded + ttl - Duration::from_millis(1), ttl));
        // At/after TTL: stale, start another worker with a new generation.
        assert!(st.should_start(loaded + ttl, ttl));
        let g2 = st.begin(loaded + ttl);
        assert_ne!(g1, g2);
        let loaded2 = loaded + ttl + Duration::from_millis(80);
        assert!(st.finish(g2, loaded2));
        assert!(!st.should_start(loaded + ttl + Duration::from_secs(5), ttl));
        assert!(st.should_start(loaded2 + ttl, ttl));
    }

    #[test]
    fn refresh_state_drops_superseded_and_duplicate_completions() {
        let t0 = abs_time(0);
        let ttl = Duration::from_secs(10);
        let mut st = RefreshState::default();
        // A worker whose spawn failed is aborted; its late completion must not
        // clear or publish over the next worker.
        let stale = st.begin(t0);
        st.abort(stale);
        assert!(!st.is_refreshing());
        assert!(
            st.should_start(t0, ttl),
            "aborted start keeps retry eligible"
        );
        let current = st.begin(t0);
        assert!(!st.should_start(t0, ttl));
        // Late completion from the aborted generation is ignored; the current
        // worker stays in flight and unloaded.
        assert!(!st.finish(stale, t0 + Duration::from_millis(50)));
        assert!(st.is_refreshing());
        assert_eq!(st.loaded_at, None);
        // First completion of the current generation publishes; a duplicate is
        // ignored too (cannot move loaded_at or clear a newer worker).
        let loaded = t0 + Duration::from_millis(100);
        assert!(st.finish(current, loaded));
        assert!(!st.finish(current, t0 + Duration::from_millis(200)));
        assert_eq!(st.loaded_at, Some(loaded));
        assert!(!st.is_refreshing());
    }

    #[test]
    fn refresh_state_force_bypasses_ttl_and_restarts_after_in_flight() {
        let t0 = abs_time(0);
        let ttl = Duration::from_secs(10);
        let mut st = RefreshState::default();
        let g1 = st.begin(t0);
        assert!(st.finish(g1, t0 + Duration::from_millis(50)));
        // Fresh data: normal calls do not start a worker.
        assert!(!st.should_start(t0 + Duration::from_secs(1), ttl));
        // Manual refresh forces a start despite the TTL and consumes the flag.
        st.force();
        assert!(st.should_start(t0 + Duration::from_secs(1), ttl));
        let g2 = st.begin(t0 + Duration::from_secs(1));
        assert!(
            !st.should_start(t0 + Duration::from_secs(1), ttl),
            "forced flag is consumed by begin"
        );
        // A click while a worker is in flight is remembered: the TTL is
        // bypassed again after that worker finishes.
        st.force();
        assert!(
            !st.should_start(t0 + Duration::from_secs(2), ttl),
            "no second worker while one is in flight"
        );
        assert!(st.finish(g2, t0 + Duration::from_secs(2)));
        assert!(st.should_start(t0 + Duration::from_secs(2), ttl));
    }

    #[test]
    fn background_cache_loads_off_thread_and_reuses_snapshot() {
        static TEST_CACHE: OnceLock<Mutex<BgCache<u32>>> = OnceLock::new();
        let cache = TEST_CACHE.get_or_init(|| Mutex::new(BgCache::new()));
        let t0 = abs_time(0);
        let slow = || {
            std::thread::sleep(Duration::from_millis(120));
            vec![1u32, 2, 3]
        };
        // First call returns the empty snapshot immediately and spawns a
        // worker; the worker publishes the loaded list off-thread.
        let before = cached_bg_list(cache, t0, BG_LIST_TTL, "ss-test-bg", slow);
        assert!(before.is_empty(), "first call must not block on the loader");
        let deadline = Instant::now() + Duration::from_secs(5);
        while lock_unpoisoned(cache).state.is_refreshing() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(!lock_unpoisoned(cache).state.is_refreshing());
        let after = cached_bg_list(
            cache,
            t0 + Duration::from_millis(500),
            BG_LIST_TTL,
            "ss-test-bg",
            || vec![9u32],
        );
        assert_eq!(after.as_slice(), &[1u32, 2, 3]);
        // Within TTL the snapshot is reused without running the loader again.
        let hit = cached_bg_list(
            cache,
            t0 + Duration::from_secs(1),
            BG_LIST_TTL,
            "ss-test-bg",
            || vec![9u32],
        );
        assert!(Arc::ptr_eq(&after, &hit), "within TTL must be an Arc clone");
        assert_eq!(hit.as_slice(), &[1u32, 2, 3]);
        // After the TTL the stale snapshot stays visible immediately while a
        // worker replaces it with the new list.
        let stale_now = t0 + BG_LIST_TTL + Duration::from_secs(2);
        let stale = cached_bg_list(cache, stale_now, BG_LIST_TTL, "ss-test-bg", || {
            std::thread::sleep(Duration::from_millis(120));
            vec![9u32]
        });
        assert_eq!(stale.as_slice(), &[1u32, 2, 3]);
        let deadline = Instant::now() + Duration::from_secs(5);
        while lock_unpoisoned(cache).state.is_refreshing() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(!lock_unpoisoned(cache).state.is_refreshing());
        let fresh = cached_bg_list(
            cache,
            stale_now + Duration::from_millis(500),
            BG_LIST_TTL,
            "ss-test-bg",
            || vec![7u32],
        );
        assert_eq!(fresh.as_slice(), &[9u32]);
        assert!(!Arc::ptr_eq(&after, &fresh));
    }

    /// Loader used by the force-refresh test: records how many workers started,
    /// how many are running right now and the peak concurrency, then returns the
    /// worker id as its only item.
    fn counting_loader(
        started: Arc<AtomicUsize>,
        active: Arc<AtomicUsize>,
        max_active: Arc<AtomicUsize>,
    ) -> impl FnOnce() -> Vec<u32> + Send + 'static {
        move || {
            let id = started.fetch_add(1, Ordering::SeqCst) + 1;
            let now_active = active.fetch_add(1, Ordering::SeqCst) + 1;
            max_active.fetch_max(now_active, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(180));
            active.fetch_sub(1, Ordering::SeqCst);
            vec![id as u32]
        }
    }

    #[test]
    fn force_refresh_bg_list_restarts_within_ttl_and_coalesces_in_flight_clicks() {
        static TEST_CACHE: OnceLock<Mutex<BgCache<u32>>> = OnceLock::new();
        let cache = TEST_CACHE.get_or_init(|| Mutex::new(BgCache::new()));
        let t0 = abs_time(0);
        let ttl = BG_LIST_TTL;
        let started = Arc::new(AtomicUsize::new(0));
        let active = Arc::new(AtomicUsize::new(0));
        let max_active = Arc::new(AtomicUsize::new(0));
        let loader = || {
            counting_loader(
                Arc::clone(&started),
                Arc::clone(&active),
                Arc::clone(&max_active),
            )
        };
        let wait_idle = || {
            let deadline = Instant::now() + Duration::from_secs(5);
            while lock_unpoisoned(cache).state.is_refreshing() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(2));
            }
            assert!(
                !lock_unpoisoned(cache).state.is_refreshing(),
                "background worker exceeded 5 s deadline"
            );
        };

        // First read returns the empty snapshot immediately and starts one worker.
        let first = cached_bg_list(cache, t0, ttl, "ss-test-force", loader());
        assert!(first.is_empty());
        assert!(lock_unpoisoned(cache).state.is_refreshing());
        wait_idle();
        assert_eq!(started.load(Ordering::SeqCst), 1);
        assert_eq!(active.load(Ordering::SeqCst), 0);

        // A fresh snapshot within the TTL is reused without spawning a worker.
        let now = t0 + Duration::from_secs(1);
        let hit = cached_bg_list(cache, now, ttl, "ss-test-force", loader());
        assert_eq!(hit.as_slice(), &[1]);
        assert_eq!(started.load(Ordering::SeqCst), 1);
        assert!(!lock_unpoisoned(cache).state.is_refreshing());

        // Forced refresh inside the TTL returns the visible snapshot immediately
        // (stale-while-refresh) while exactly one worker reloads.
        let stale = force_refresh_bg_list(cache, now, ttl, "ss-test-force", loader());
        assert_eq!(
            stale.as_slice(),
            &[1],
            "forced refresh must return the visible snapshot without blocking"
        );
        assert!(lock_unpoisoned(cache).state.is_refreshing());
        wait_idle();
        assert_eq!(started.load(Ordering::SeqCst), 2);
        let fresh = cached_bg_list(cache, now, ttl, "ss-test-force", loader());
        assert_eq!(fresh.as_slice(), &[2]);
        assert_eq!(
            started.load(Ordering::SeqCst),
            2,
            "within TTL after a forced load must not spawn"
        );

        // Two forced clicks while worker #3 is in flight: no duplicate worker; the
        // second click is remembered and runs once after the in-flight load ends.
        let first_click = force_refresh_bg_list(cache, now, ttl, "ss-test-force", loader());
        assert_eq!(first_click.as_slice(), &[2]);
        assert!(lock_unpoisoned(cache).state.is_refreshing());
        let second_click = force_refresh_bg_list(cache, now, ttl, "ss-test-force", loader());
        assert_eq!(
            second_click.as_slice(),
            &[2],
            "a click during in-flight refresh keeps the stale snapshot visible"
        );
        wait_idle();
        assert_eq!(
            started.load(Ordering::SeqCst),
            3,
            "no duplicate worker while one is already in flight"
        );

        // The remembered click starts worker #4 on the next read, which returns
        // worker #3's published snapshot while #4 runs (stale-while-refresh).
        let after_first = cached_bg_list(cache, now, ttl, "ss-test-force", loader());
        assert_eq!(after_first.as_slice(), &[3]);
        assert!(lock_unpoisoned(cache).state.is_refreshing());
        wait_idle();
        let after_second = cached_bg_list(cache, now, ttl, "ss-test-force", loader());
        assert_eq!(after_second.as_slice(), &[4]);
        assert_eq!(started.load(Ordering::SeqCst), 4);
        assert_eq!(
            max_active.load(Ordering::SeqCst),
            1,
            "at most one worker may run at a time"
        );
    }

    #[test]
    fn cached_bg_list_with_state_pairs_snapshot_with_in_flight_flag() {
        static TEST_CACHE: OnceLock<Mutex<BgCache<u32>>> = OnceLock::new();
        let cache = TEST_CACHE.get_or_init(|| Mutex::new(BgCache::new()));
        let t0 = abs_time(0);
        // First read returns before the slow worker publishes and reports it in flight.
        let (first, refreshing) =
            cached_bg_list_with_state(cache, t0, BG_LIST_TTL, "ss-test-pair", || {
                std::thread::sleep(Duration::from_millis(120));
                vec![7u32]
            });
        assert!(first.is_empty(), "first read must not block on the loader");
        assert!(refreshing, "first read must report the worker in flight");
        // Poll with the coherent read: the call that observes `refreshing == false`
        // must already return the published snapshot (no lost-wakeup window).
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let (snapshot, refreshing) = cached_bg_list_with_state(
                cache,
                t0 + Duration::from_millis(1),
                BG_LIST_TTL,
                "ss-test-pair",
                || vec![9u32],
            );
            if !refreshing {
                assert_eq!(
                    snapshot.as_slice(),
                    &[7u32],
                    "snapshot must be published by the time the in-flight flag clears"
                );
                break;
            }
            assert!(
                Instant::now() < deadline,
                "background worker exceeded 5 s deadline"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        // Fresh read within TTL: no worker, same snapshot.
        let (hit, refreshing) = cached_bg_list_with_state(
            cache,
            t0 + Duration::from_millis(2),
            BG_LIST_TTL,
            "ss-test-pair",
            || vec![9u32],
        );
        assert!(!refreshing);
        assert_eq!(hit.as_slice(), &[7u32]);
    }

    #[test]
    fn running_apps_frame_loads_off_thread_and_force_refresh_restarts_within_ttl() {
        let t0 = Instant::now();
        // First frame read starts the background worker and must not block on
        // window/process enumeration. Poll with the coherent read until the worker
        // publishes: only then is the initial load attempt complete.
        let _ = running_apps_frame(t0);
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let (_, refreshing) = running_apps_frame(t0 + Duration::from_millis(1));
            if !refreshing {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "running-apps worker exceeded 5 s deadline"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(running_apps_ready(), "completed attempt stamps loaded_at");
        let loaded = running_apps_loaded_at().expect("initial load timestamp");

        // Forced refresh inside the TTL: returns immediately with the visible
        // snapshot and starts a new worker (whose completion moves loaded_at).
        let _stale = force_refresh_running_apps(t0 + Duration::from_millis(2));
        assert!(
            running_apps_refreshing() || running_apps_loaded_at() != Some(loaded),
            "forced refresh must start a new background load even inside the TTL"
        );
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let (_, refreshing) = running_apps_frame(t0 + Duration::from_millis(3));
            if running_apps_loaded_at() != Some(loaded) && !refreshing {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "forced running-apps worker exceeded 5 s deadline"
            );
            std::thread::sleep(Duration::from_millis(2));
        }
        assert!(running_apps_ready());
        assert_ne!(running_apps_loaded_at(), Some(loaded));
    }

    #[test]
    fn cached_monitors_reuses_snapshot_within_ttl_and_refreshes_after() {
        let t0 = abs_time(0);
        let first = cached_monitors(t0);
        let hit = cached_monitors(t0 + MONITORS_TTL - Duration::from_millis(1));
        assert!(Arc::ptr_eq(&first, &hit), "within TTL must be an Arc clone");
        let refreshed = cached_monitors(t0 + MONITORS_TTL + Duration::from_millis(1));
        assert!(
            !Arc::ptr_eq(&first, &refreshed),
            "after TTL must re-enumerate into a fresh snapshot"
        );
    }
    #[test]
    fn tray_size_caps_to_small_work_area_and_keeps_default_on_normal_screens() {
        let normal = TrayGeom {
            cursor: (0, 0),
            work: (0, 0, 1920, 1080),
            dpi: 96,
        };
        assert_eq!(tray_size_for_geom(&normal), Vec2::new(TRAY_W, TRAY_H));
        let small = TrayGeom {
            cursor: (0, 0),
            work: (0, 0, 300, 320),
            dpi: 96,
        };
        let size = tray_size_for_geom(&small);
        assert_eq!(size.x, 284.0);
        assert_eq!(size.y, 304.0);
        // High-DPI work area is converted to logical px before clamping.
        let hidpi_small = TrayGeom {
            cursor: (0, 0),
            work: (0, 0, 600, 600),
            dpi: 192,
        };
        let size = tray_size_for_geom(&hidpi_small);
        assert_eq!(size, Vec2::new(284.0, 284.0));
        // Settings minimum shrinks on a small work area but keeps 900x600 when
        // there is room.
        assert_eq!(settings_min_size_for_geom(&normal), Vec2::new(900.0, 600.0));
        assert_eq!(settings_min_size_for_geom(&small), Vec2::new(284.0, 304.0));
        assert_eq!(
            settings_min_size_for_geom(&TrayGeom {
                cursor: (0, 0),
                work: (0, 0, 1000, 500),
                dpi: 96,
            }),
            Vec2::new(900.0, 484.0)
        );
    }

    #[test]
    fn onboarding_finish_applies_defaults_only_on_first_run() {
        use smoothscroll_core::settings::AppSettings;
        let mut settings = AppSettings {
            step_size_px: 300.0,
            animation_time_ms: 777.0,
            horizontal_smoothness: false,
            ..AppSettings::default()
        };
        let custom = settings.clone();
        crate::ui::logic::finish_onboarding(&mut settings, true, 1234);
        let mut expected = custom.clone();
        expected.onboarding_completed_at = Some(1234);
        assert_eq!(settings, expected, "replay must preserve custom tuning");
        assert_eq!(settings.onboarding_completed_at, Some(1234));

        let mut fresh = custom.clone();
        crate::ui::logic::finish_onboarding(&mut fresh, false, 5678);
        assert_eq!(fresh.onboarding_completed_at, Some(5678));
        assert_ne!(fresh.step_size_px, 300.0);
        assert!(
            (fresh.step_size_px - smoothscroll_core::settings::DEFAULT_STYLE_STEP_PX).abs() < 1e-9
        );
    }
    #[test]
    fn backup_path_matches_requires_same_nonempty_path() {
        use std::path::Path;
        let p = Path::new("/tmp/backup.json");
        assert!(backup_path_matches(" /tmp/backup.json ", p));
        assert!(backup_path_matches("/tmp/backup.json", p));
        assert!(!backup_path_matches("", p));
        assert!(!backup_path_matches("/tmp/other.json", p));
    }
    #[test]
    fn resolve_theme_with_high_contrast_overrides_all_preferences() {
        use crate::ui::logic::resolve_theme_with;
        for theme in [Theme::Light, Theme::Dark, Theme::System] {
            for system in [None, Some(egui::Theme::Light), Some(egui::Theme::Dark)] {
                let hc = resolve_theme_with(theme, system, true);
                assert!(hc.dark, "HC uses dark base visuals");
                assert!(
                    hc.high_contrast,
                    "HC flag preserved for {theme:?}/{system:?}"
                );
                let normal = resolve_theme_with(theme, system, false);
                assert!(!normal.high_contrast);
                assert_eq!(
                    normal.dark,
                    crate::ui::logic::resolve_dark_pref(theme, system),
                    "non-HC path unchanged"
                );
            }
        }
    }
}
