# SmoothScroll v1.41 — Product / UI Feature Spec (for the native Rust rewrite)

Status: research draft for the rewrite team · scope: Windows 10/11 personal use · app version **1.41.0** (bundled changelog; schema version **3**).
Author: `spec-analyst2` (builds on the crashed agent's `.research/` artifacts; no re-extraction of WASM engine math — see the engine research for formulas).

> **Native rewrite note (2026-12-19):** this document remains the historical
> v1.41 reference. The native build has since removed the preset grid, the
> profile preset picker, and the preset-based onboarding branches in favour of
> one built-in default feel (`144 px / 260 ms / Physics / Fine / accel 4`);
> old preset configs and the first Legacy-based default are migrated once. The
> upstream Tauri web landing page (`landing/`) was also removed from this fork
> — this project is only the desktop tool; `landing/...` paths cited below are
> historical research sources from the original author's site, not files or a
> deploy target in this repository. See
> [xiaomi-feel.md](xiaomi-feel.md) for the new default and its rationale.

This document specifies **what the product does and what the UI must offer**, with exact labels (en + zh), settings schema, routing precedence, backend command surface, and an acceptance checklist. Engine math (easing/physics/pacing formulas) is out of scope; where the UI implies an engine contract it is marked as such.

## Key takeaways (for the rewrite team)

1. **UI shape:** 7 tabs — Scroll (master switch + 9 presets + Reverse direction), Advanced (Advanced scroll 14 controls → Animation incl. Engine V3/pacing/A-B → Direction 6 controls), Devices (Touchpad, Per-device profiles, Monitor profiles), Apps (Per-app assignments + Scroll profiles + Monitor profiles), Game mode, Behavior, About (About + Support + Backup). Statistically hidden: Stats tab. Sidebar groups **Tuning** / **Rules & System**; mobile has 4 tabs + More sheet.
2. **Engine V3 has no mode setting:** mode is derived — `motion_options.adaptive` > `physics` > (`animation_easing && easing_mode==="Pulse"`) > `legacy`. **Live config = Pulse + Fine (1) + compositor pacing on + Windows timing + safety off**, so V3 is a daily-use feature for this user, not a curiosity. V3 panel lives in **Advanced › Animation**; A/B is a pure WASM simulation (no backend/persistence); safety mode forces Legacy while keeping saved choices; pacing changes need restart and report a worker status.
3. **V3 Chinese is missing:** 48/50 `motion_v3.*` keys are English in `app-zh.json`; only `description_cross_platform` is Chinese and `reversal_desc` has a stale shorter translation. With `language:"zh"`, the live app shows the V3 area in English — decide translate vs preserve English.
4. **Motion defaults are now verified** by the A/B WASM `{}` fingerprint: step 144, animation 220 ms, acceleration max 10, max velocity 20, tail ratio 5, QuinticOut, easing on, precision `legacy`, `engine_timing:"windows"`; preset table is 9 presets × 4 fields. Live values are user-customized (120/360/7/15/3, Pulse, unit precision).
5. **Precedence (documented):** App on Monitor > App > Monitor > Global default; `"__disabled__"` = Disabled (pass-through); game mode pauses known games; Windows-native auto-disable with Force-enable override; device profiles (mode/force-enabled/bypass + speed/step/reverse) overlay. Full pass-through order, device-force vs game mode, Raw vs discrete apps, and Alt-as-precision are **not documented** — `routing.rs` is a proposal to validate.
6. **Input conflicts to resolve before acceptance:** `modifier_passthrough` has **no UI** (onboarding Coder/Designer sets `{ctrl:true, alt:true}`); latest SEO prose says ctrl off + smooth_zoom off = **smoothed Ctrl+Wheel with Ctrl preserved**, while `routing.rs` passes it raw; the **precision-scroll modifier key is unknown** (UI says only "the precision modifier"; `routing.rs` assumes Alt; quick/precise are absent from changelog/docs); A/B wasm shows coarse **12-px quantum** for `legacy`/`twelve` precision and legacy timing (delta −15 → −24 px vs −18 with `unit`).
7. **Hidden/legacy schema:** `edge_scroll_*` is evidence-free (no UI/i18n/docs/changelog/WASM/routing) — preserve only; `discrete_wheel_apps` hidden (live empty) yet docs say REAPER is automatic and SEO says discrete overrides Raw; `excluded_apps` has no UI (use `app_profiles[app]="__disabled__"`; legacy list still honored); `modifier_passthrough`, `direction_sync_enabled`, `active_profile`, `show_tray_icon_state` backend-only; `preserve_wheel_shortcuts` i18n-only/dead; stats tab hidden but `stats.json` still written.
8. **Backend surface for the existing React UI:** 57 custom commands (49 invoked, 8 dead) + 6 plugin commands + 7 backend→frontend events; `get_default_settings`/`save_settings` (full Settings, `{hotkey_error?}`), profiles/assignments, foreground context + 2 s polling, `resize_tray_panel` physical px, updater plugin, announcements, onboarding commands. Full tables in §7.
9. **Stale docs trap:** root `CHANGELOG.md` ends at 1.36.0; the bundled changelog (decoded at `.research/spec/notes/changelog-1.41.md`) is authoritative through 1.41.0. `landing/` docs are ~v1.36 (six presets, different tab grouping, touchpad "On" vs live/core `false`, "smart defaults pick presets" — false). 9 presets render; touchpad default needs backend confirmation.
10. **Evidence base & companions:** this doc synthesizes `.research/spec/notes/{engine-v3,backend-api,screens,input-semantics}.md`; 603 i18n keys, 57 commands, 28 game icons/assets, 7 events, schema 3, live `settings.json`/`stats.json` snapshot.

## Contents

- [0. Sources, evidence key, and confidence](#0-sources-evidence-key-and-confidence)
- [1. Feature inventory and priorities (personal Windows use)](#1-feature-inventory-and-priorities-personal-windows-use)
- [2. Settings schema](#2-settings-schema) — persistence, globals, structured objects, profile/device schemas, hidden fields
- [3. Tabs, sidebar, and exact UI labels (en + zh)](#3-tabs-sidebar-and-exact-ui-labels-en--zh) — shell, Scroll, Advanced, **Engine V3**, Devices, Apps, Game mode, Behavior, About, shortcuts sheet, i18n
- [4. Tray, hotkey/autostart, onboarding, What's New, backup, stats](#4-tray-hotkeyautostart-onboarding-whats-new-backup-stats)
- [5. Profiles, presets, routing precedence, exclusions, special app lists](#5-profiles-presets-routing-precedence-exclusions-special-app-lists)
- [6. Input handling semantics](#6-input-handling-semantics-ui--changelog--docs--candidate-engine-model) — modifier passthrough, Shift/horizontal, zoom, quick/precise, touchpad, high-res, output modes, edge scroll, changelog trail
- [7. Backend command surface (frontend → Tauri IPC)](#7-backend-command-surface-frontend--tauri-ipc)
- [8. Acceptance checklist for the native rewrite](#8-acceptance-checklist-for-the-native-rewrite)
- [Appendix A — Conflict & ambiguity register](#appendix-a--conflict--ambiguity-register-and-recommended-resolutions)
- [Appendix B — Open questions for lead / engine / Windows testers](#appendix-b--open-questions-for-lead--engine--windows-testers)
- [Appendix C — Evidence index & companion notes](#appendix-c--evidence-index--companion-notes)

## 0. Sources, evidence key, and confidence

| Tag | Artifact | Notes |
|---|---|---|
| `S:line` | `.research/spec/pretty/Settings-BZsFiqGp.pretty.js` | main app shell, tabs, Advanced/Animation/V3/Direction/Apps/About components |
| `I:line` | `.research/spec/pretty/index-DY7DZEZn.pretty.js` | API wrapper (`Ke`), store, events, platform flags, process-key canonicalizer |
| `P:` / `D:` / `A:` | `ProfilesSection-*.pretty.js` / `DeviceProfilesSection-*.pretty.js` / `AdvancedScrollSection-*.pretty.js` | profile editor, per-device profiles, "Advanced scroll" card |
| `T:` / `O:` / `W:` / `B:` / `Ab:` / `PG:` / `GM:` / `TP:` / `MP:` / `BH:` | `TrayPanel` / `OnboardingWizard` / `WhatsNewModal` / `BackupSection` / `AboutSection` / `PermissionGate` / `GameModeSection` / `TouchpadSection` / `MonitorProfiles` / `BehaviorSection` pretty chunks | secondary screens; `BH` = BehaviorSection `BehaviorSection-B0rDl4V8.pretty.js` |
| `i18n` | `.research/app-en.json`, `.research/app-zh.json` (flattened: `.research/spec/i18n-flat.txt`) | 603 flat keys; zh values verified per key |
| `live` | `/mnt/c/Users/logilong/AppData/Roaming/SmoothScroll/SmoothScroll/config/settings.json` (+ `stats.json`) | read 2026-12-18 23:11 CST; user has a non-default V3 config |
| `CL x.y.z` | bundled changelog in `.research/extracted/assets/CHANGELOG-Dh1HB4VR.js` (decoded copy: `.research/spec/notes/changelog-1.41.md`) | current through **1.41.0 (2026-12-08)** |
| `docs` / `SEO` | `landing/lib/i18n/en.json` (`howItWorks.tabs`, `faq`, `shortcuts`), landing pages; `landing/lib/seo/intent-pages.ts` (`SEO`) | public docs, partly stale (shows v1.36.0, "six presets", different tab grouping); `SEO` prose is newer (mentions Ctrl passthrough, REAPER automatic, Raw override) but secondary/unversioned |
| `WASM` | `.research/engine/probe.cjs` A/B probe of `smoothscroll_core_bg-DtO-eeSG.wasm` (`input-semantics.md` §16) | motion-core simulation only; no routing/modifiers/process/zoom; useful for defaults/quantity probes |
| `core` | `crates/smoothscroll-core/src/{settings,presets,routing}.rs` (teammate's in-progress rewrite model) | used **only** for default-value provenance / cross-check; **not** authoritative for Tauri defaults |
| `note:` | `.research/spec/notes/{engine-v3,backend-api,screens,input-semantics}.md` | sub-analyst working notes (longer tables/evidence) |

**Version conflict (important):** repo-root `CHANGELOG.md` is **stale** (ends at 1.36.0 and its tail contains unrelated old project notes). The real v1.41 changelog ships inside the app bundle (`CHANGELOG-Dh1HB4VR.js`) and is what What's New/forced-update consume. Any statement sourced only from root `CHANGELOG.md` must be treated as history ≤1.36.0.

**Defaults caveat:** Tauri's authoritative defaults come from the backend command `get_default_settings` (`I:12971`), which is **not** in the frontend artifacts. The frontend store starts with `settings: null, defaults: null` and hydrates both (`I:13521-13531`). Defaults in §2 are marked `[docs]`, `[CL]`, `[core]`, or `[?]`. Motion-core defaults were verified by probing the bundled A/B WASM with `{}` (`input-semantics.md` §16): `step_size_px` 144, `animation_time_ms` 220, `acceleration_max` 10, `max_velocity` 20, `tail_to_head_ratio` 5, `easing_mode` `QuinticOut`, `animation_easing` true, `motion_options.precision` `legacy`, `engine_timing` `windows`. Non-motion defaults remain inferred from docs/fallbacks/core; verify against an installed v1.41 fresh profile before claiming byte-identical defaults.

**Live config snapshot (2026-12-18):** the user is a non-default V3 user: `easing_mode:"Pulse"` + `animation_easing:true` + `motion_options.precision:"unit"` ⇒ derived mode **Pulse** with Fine (1) output; `compositor_pacing:true`; `engine_timing:"windows"`; `suspend_v3_motion:false`; `language:"zh"`, `theme:"Dark"`; `horizontal_smoothness:true`, `shift_wheel_behavior:"ConvertToHorizontal"`, `force_enable_all_apps:true`; `onboarding_completed_at:1797582095` (2026-12-18 16:21:35 +08:00); `profiles:[]`, `app_profiles:{}`, `device_profiles:[]`, `monitor_profiles:[]`, `app_monitor_profiles:[]`, `vertical_to_horizontal_apps:[]`, `edge_scroll_enabled:false`. `stats.json` has one day (`2026-12-18`) and 5 apps in `app_distances` (`msedge`, `Code`, `QQ`, `Feishu`, `Weixin`).

---

## 1. Feature inventory and priorities (personal Windows use)

Priority key: **P0** required for the rewrite to be usable daily; **P1** important parity for this user; **P2** parity/polish; **P3** optional / legacy / non-Windows; **P4** do not port (dead, misleading, or non-goal). "UI" = user-visible surface; "cfg" = config-only (no UI in v1.41).

| # | Feature | Priority | Evidence / notes |
|---|---|---|---|
| 1 | System-wide wheel smoothing engine (global on/off; captures wheel, emits smooth output; app/window aware) | P0 | core product; `I` API, live `enabled:true`; engine math out of scope here |
| 2 | Global enable toggle: Settings master switch, tray icon, global hotkey (default `Ctrl+Alt+S`) | P0 | `S:5698-5788` (master), `I:12966-12989`, `docs.shortcuts`, live `enable_global_hotkey:true` |
| 3 | Tray icon + compact tray panel (left-click toggle; double-click open Settings; right-click panel: current app, profile pill, smoothing toggle, Settings, Quit) | P0 | `docs.shortcuts`; bundled CL 1.38 "Exit directly when selecting Quit from the system tray"; `T:`; `tray.*` i18n |
| 4 | Settings window shell: sidebar with 7 tabs, mobile bottom nav + More sheet, theme (Light/System/Dark), 14-language selector, version label, Buy Me a Coffee shortcut | P0 | `S:317`, `S:4425-4485`, `S:5128-5140`, `S:4586-4750` |
| 5 | Presets (9: slow/default/fast/snappy/mac_like/linear/office/design/reading; 4 fields each) | P0 | `S:5550-5567`; `presets.*` i18n |
| 6 | Onboarding wizard: intro 3 paths + guided 3 steps (use case → feel → try-out), auto-shown only on fresh defaults | P0 | `O:`; `I:13023-13024`; `S:8685-8710`; live `onboarding_completed_at` set |
| 7 | Persistent settings (`%APPDATA%\SmoothScroll\SmoothScroll\config\settings.json`, schema 3), optimistic patch + debounced save, hotkey-error toast, write-lock safety | P0 | `I:13490-13610`; `backup.write_locked*` |
| 8 | Auto-disable in games (Game Mode): toggle, 28 built-in known games, searchable `.exe` picker with icons, add/remove, status | P0 (user plays games) | `GM:`; `game_mode.*`; live `game_mode_enabled:true` |
| 9 | Auto-disable in Windows native apps + "Force Smooth on All Apps" override | P0 | `BH:1-296` (`BehaviorSection`); `docs` FAQ UWP; live `auto_disable_windows_apps:true`, `force_enable_all_apps:true` |
| 10 | Per-app assignments: Disable (pass-through) / assign a profile, optionally scoped to one monitor; vertical-to-horizontal toggle per app | P0 | `S:7608-7810`; `app_profiles.*`; live empty but core routing |
| 11 | Custom scroll profiles: create/edit/delete; full field set incl. V3/easing/zoom/direction; apply preset; suggested profile; assignment counts | P1 | `P:`; `profiles.*` |
| 12 | Monitor profiles: per-display profile selection; app-on-monitor precedence | P1 | `MP:`; `app_profiles.description`; CL 1.36 |
| 13 | Per-device (mouse) profiles: mode (global/enabled/disabled), speed multiplier, step size, reverse direction; matched by `VID:PID` | P1 | `D:`; `device_profiles.*`; live `device_profiles:[]` |
| 14 | Direction/input semantics: reverse direction, smooth horizontal wheel, Shift+Wheel→horizontal, invert horizontal, smooth zoom, invert zoom, Reduce Motion | P1 | `S:7086-7148`, `A:`; §6 |
| 15 | Quick / precise scroll multipliers (quick modifier selector + 2.5× / 0.35× sliders) | P1 | `A:297-383`; live defaults; §6 |
| 16 | High-resolution wheel controls + screen-span normalization + max speed cap + coast brake | P1 | `A:201-293`; live defaults; §6 |
| 17 | Engine V3 (Pulse/Physics/Adaptive): mode select (derived), output precision, responsive reversal, detent cadence, flick momentum, safety mode, reset-to-legacy | P1 (live user runs Pulse/Fine) | `S:6134-6166`, `S:6695-6865`, `S:7033-7066`; `motion_v3.*`; §3.4 |
| 18 | Compositor/VSync pacing toggle + active worker status/refresh + env override/restart notes | P1 (live `compositor_pacing:true`) | `S:6866-6948`; `I:12970`; §3.5 |
| 19 | A/B motion comparison (WASM simulation; collapsed `<details>`; 4 scenarios, 2 sides, advanced toggle, metrics, play/reset; no persistence) | P2 | `S:6204-6570`; note `engine-v3.md` §4 |
| 20 | Physics/Adaptive live preview scroll pane (in profile editor and Animation card when physics/adaptive) | P2 | `S:6571-6672`, `S:6673-6694`, `P:324-325` |
| 21 | Touchpad section: live input-source detection (Wheel / HighResWheel / Touchpad), smoothing toggle, pixel multiplier, acceleration factor | P1 | `TP:`; `I:13047`; live touchpad disabled |
| 22 | Backup & restore: export via native save dialog, import (overwrite confirm, write-lock handling), corrupt/future-schema recovery | P1 | `B:`; `backup.*`; `I:12978` |
| 23 | What's New modal (bundled changelog, per-version sections, dismiss stored via announcement/seen state) + owner announcement banner (dismiss persisted) | P2 | `W:`; `AnnouncementBanner`; `I:13025-13026`; CL 1.41 "publish owner issue announcements to app" |
| 24 | About: version, author, homepage link, open log folder, re-run setup wizard, update checker/downloader/install/restart, release notes | P2 (updates P2; log folder P1 support) | `Ab:`; `about.*`; `I:12983-12995` |
| 25 | Keyboard shortcuts sheet (`?` or `Ctrl+/`), accessible labels, focus rings, 44px touch targets | P2 | `S:8107-8186`; `docs.shortcuts` |
| 26 | Reduce Motion: `Auto` (follow OS) / `Always instant` / `Never`; status line; applies to live smoothing, preview, and A/B | P1 | `BH:262-290`; `I:13022`; live `Auto` |
| 27 | Scroll statistics (candidate tab hidden; see §4.6): daily distance, notches, active time, top apps, peak velocity, profile switches, reset | P2 (not exposed in v1.41 UI; backend + stats.json exist) | `tabs.stats` unused in `S`; `I:13025`; `stats.json`; CL "hide stats tab" |
| 28 | Permission gate / hook health (Windows: retry hook install, health status; macOS/Linux: accessibility/uinput flows) | P1 Windows hook retry; P3 other OS | `PG:`; `I:12985-12995`; `behavior` git config; CL 1.35.1 |
| 29 | 14 locales (`en`, `vi`, `zh`, `fr`, `de`, `hi`, `id`, `it`, `ja`, `ko`, `pt-BR`, `es`, `tr`, `ru`; `I:13331`), runtime switch | P2 (en + zh must be complete; V3 is not translated) | `I:12860-12910` (`zd` list via `language.*`), `language` i18n; §3.7 |
| 30 | Single-instance / tray-only startup (`start_minimized`), autostart registration (`start_with_os`) | P1 | `I:12980-12984`; `BehaviorSection`; live both true |
| 31 | Support card (Buy Me a Coffee + Vietnam bank QR) | P3 | `S:7811-7890`; `support.*` |
| 32 | Config-only/legacy fields: `excluded_apps`, `discrete_wheel_apps`, `modifier_passthrough`, `edge_scroll_*`, `direction_sync_enabled`, `active_profile`, `show_tray_icon_state`, `preserve_wheel_shortcuts` (i18n only) | P2 preserve on disk; **P4 no UI** (except onboarding writes `modifier_passthrough`) | §2.6, §6; live contains several |
| 33 | macOS/Linux-specific UI: Cmd/Super hotkey labels, "Start at Login"/"Start with system", accessibility/uinput permission screens, platform-conditional Force/auto-disable | P3/P4 | `I` platform flags; `BehaviorSection` `S`/`A`; not needed for personal Windows |
| 34 | Auto-updater / forced update / trusted-device skip / Sentry | P3/P4 | `ForcedUpdateModal`, `I:12992`, `error_boundary`; Sentry explicitly disabled (`I:13828`) |
| 35 | Stats tab UI (`tabs.stats.*`, `stats.*`) | P4 unless product decides to surface it | `tabs.stats` hidden since ~1.13 (CL); only `stats.json` writer remains |

**Recommended rewrite priority order:** P0 core loop + settings + tray/hotkey + onboarding + profiles/exclusions + game mode → V3 (Pulse/Fine, pacing toggle/status) → Direction/zoom/quick/precise/high-res → profiles/devices/monitor routing → backup/what's new/about → A/B compare & preview → support/stats/other-OS.

---

## 2. Settings schema

### 2.1 Persistence contract

- File: `%APPDATA%\SmoothScroll\SmoothScroll\config\settings.json` (same directory as `stats.json` and `logs/`). `settings_schema_version: 3`.
- `get_settings` → full object; `get_default_settings` → full default object; `save_settings({settings})` → may return `{hotkey_error?: string}` (`I:13010-13012`, `I:13501`, `I:13537-13560`). Patch semantics: UI shallow-merges into settings, bumps a revision, debounced save (`Gm`), `saveNow()` immediate on some actions (preset click `S:5591`, backup import, toggle fallbacks).
- **Unknown fields must be preserved** (forward/backward compatibility). Profiles/device/monitor objects tolerate missing/extra fields. `core` structs keep `#[serde(flatten)] extra`.
- **Write lock:** if the on-disk file has a newer schema (`write_locked_future_schema`) or is corrupt (`write_locked_corrupt`, corrupt file backed up to `write_locked_backup`), automatic saves pause; UI offers "Reset to defaults & unlock" / "Keep current & unlock". Import is disabled while locked. (`B:`; `backup.write_locked*`.)
- **Process keys** are canonicalized: trim, strip a trailing `.exe` (case-insensitive), collapse whitespace, lowercase (`jl`, `I:12837-12846`; `At`/`jh` equivalent in Settings). Store keys are e.g. `notepad`, `msedge`, `code`; known-games list keeps `.exe` spellings. `app_profiles` keys are canonical; `game_mode_known_apps`, `vertical_to_horizontal_apps`, `excluded_apps`, `discrete_wheel_apps` normalize via the same helper.
- **Atomic-ish save & revert:** on save failure the UI toasts `errors.save_failed` and re-fetches settings if revision still current. If `hotkey_error` is returned, settings stay saved and a toast/alert shows the hotkey error (`errors.save_ok_hotkey_failed`).
- Live `settings.json` ordering (for byte-compatible writer): top-level key order as listed in §2.2; arrays/maps sorted as in live (`app_profiles` BTreeMap order; `profiles` insertion order). Unknown top-level keys should be preserved.

### 2.2 Global settings table

Default provenance: `[docs]` landing docs defaults; `[CL]` bundled changelog; `[core]` rewrite model; `[F]` frontend fallback literal; `[?]` not directly observable. **Live** = user's config value. UI location uses tab › card › control (see §3 for labels).

#### Motion & timing (global + profile fields)

| Key | Type / default | Range / enum | Live | UI (v1.41) |
|---|---|---|---|---|
| `settings_schema_version` | int · 3 | 3 | 3 | none (migration/write-lock) |
| `enabled` | bool · `true` [docs] | — | `true` | Scroll › master switch; tray; hotkey |
| `step_size_px` | number px · `144` [docs] | 10–500 step 5 | `120` | Advanced › Advanced scroll › Step size |
| `animation_time_ms` | number ms · `220` [docs] | 50–1500 step 10 | `360` | Advanced › Advanced scroll › Animation time |
| `animation_time_enabled` | bool · `true` [CL 1.31/1.34] | — | `true` | Advanced › Direction › Animation time (switch, id `animation-time-enabled`); disables V3 when false |
| `acceleration_max` | number × · `10` [docs] | 1–20 step 1 | `7` | Advanced › Advanced scroll › Max acceleration |
| `max_velocity` | number · `20` [docs] | 5–50 step 1 | `15.0` | Advanced › Advanced scroll › Max velocity |
| `tail_to_head_ratio` | number · `5` [docs] | 1–20 step 1 | `3` | Advanced › Advanced scroll › Tail to head ratio |
| `animation_easing` | bool · `true` [docs] | — | `true` | Advanced › Animation › Smooth easing; Pulse mode forces true |
| `easing_mode` | enum · `QuinticOut` [docs] | `ExponentialOut`, `CubicOut`, `QuinticOut`, `Linear`, `Pulse` | `Pulse` | Advanced › Animation › Easing curve select |
| `motion_options` | object · defaults [CL 1.38 opt-in] | see §2.3 | `{precision:"unit", cancel_on_reversal:false, detent_cadence:false, physics:false, adaptive:false, flick_momentum:false}` | Advanced › Animation › Engine V3 (+ per-profile) |
| `reverse_wheel_direction` | bool · `false` [docs] | — | `false` | Scroll › Reverse direction; profile editor |
| `horizontal_smoothness` | bool · `false` [docs; CL 1.34 turned off by default] | — | `true` | Advanced › Direction › Smooth horizontal wheel; profile editor |
| `shift_wheel_behavior` | enum · `Preserve` [docs "Off"; core] | `Preserve`, `ConvertToHorizontal` | `ConvertToHorizontal` | Advanced › Direction › Convert Shift + Wheel to horizontal; profile editor |
| `wheel_output_mode` | enum · `SmoothPulses` [docs/core] | `SmoothPulses`, `PreserveWholeNotches`, `Raw` | `SmoothPulses` | Advanced › Advanced scroll › Wheel compatibility; profile editor. **Native update 2026-12-19:** `PreserveWholeNotches` is the legacy compatibility output (V3 off, no acceleration/flick), preserves input notch count (3 rolling notches → exactly three 120-unit steps), emits whole 120 multiples and clears pending; default `SmoothPulses`/Physics unchanged. |
| `horizontal_invert` | bool · `false` [docs] | — | `false` | Advanced › Direction › Invert horizontal direction (global only) |
| `smooth_zoom` | bool · `false` [docs; CL 1.34 off by default] | — | `false` | Advanced › Direction › Smooth zoom; profile editor |
| `zoom_invert` | bool · `false` [docs] | — | `false` | Advanced › Direction › Invert zoom direction; profile editor |
| `zoom_sensitivity` | number × · `1.0` [core] | 0.25–4 step 0.25 (`P:471-477`) | `1.0` | **profile editor only** (no global slider; global default used when profile lacks it) |
| `coast_brake_on_reversal` | bool · `false` [core] | — | `false` | Advanced › Advanced scroll › Coast brake on reversal; profile editor |
| `max_speed_px_s` | number\|null · `null` [core] | `null` = Unlimited; enabled default `4800`; 600–24000 step 200 (`A:215-236`) | `null` | Advanced › Advanced scroll › Max output speed cap; profile editor |
| `high_res_soft_knee_boost` | number × · `0.0` [core/F] | 0–4 step 0.1 | `0.0` | Advanced › Advanced scroll › High-res soft-knee boost; profile editor; device profiles (unexposed) |
| `high_res_grab_grace_ms` | number ms · `0` [core/F] | 0–1000 step 25 | `0` | Advanced › Advanced scroll › High-res stop grace; profile editor; device profiles (unexposed) |
| `screen_span_scale` | bool · `false` [core/F] | — | `false` | Advanced › Advanced scroll › Screen-span normalization |
| `precise_scroll_multiplier` | number × · `0.35` [core/F] | 0.05–1 step 0.05 | `0.35` | Advanced › Advanced scroll › Precise scroll multiplier |
| `quick_scroll_multiplier` | number × · `2.5` [core/F] | 1–10 step 0.1 | `2.5` | Advanced › Advanced scroll › Quick scroll multiplier |
| `quick_scroll_modifier` | enum · `"none"` [core/F] | `none`, `ctrl`, `alt`, `shift`, `ctrl_alt` | `"none"` | Advanced › Advanced scroll › Quick scroll modifier |
| `engine_timing` | enum · `"windows"` [CL 1.34 default window scheduler] | `windows`, `legacy` (only `legacy` tested in JS; A/B forces `windows`) | `"windows"` | **no UI**; env/backend control; V3 disabled when `legacy` |
| `compositor_pacing` | bool · `false` [CL 1.38 "optional"; core] | — | `true` | Advanced › Animation › Compositor / VSync (Windows only) |
| `suspend_v3_motion` | bool · `false` [core] | — | `false` | Advanced › Animation › Safety mode · Legacy everywhere (global only) |
| `respect_reduce_motion` | enum · `"Auto"` [docs/core] | `Auto`, `Always`, `Never` | `"Auto"` | Behavior › Respect system Reduce Motion + OS status line |

#### Behavior / system / locale

| Key | Type / default | Range / enum | Live | UI |
|---|---|---|---|---|
| `start_with_os` | bool · `false` [docs/core] | — | `true` | Behavior › Start with Windows (OS-dependent label; Windows uses `settings.start_with_os.title`, Linux `tray.start_with_system`, macOS `tray.start_with_macos`) |
| `start_minimized` | bool · `true` [docs/core] | — | `true` | Behavior › Start minimized to tray |
| `enable_global_hotkey` | bool · `true` [docs/core] | — | `true` | Behavior › Global hotkey |
| `hotkey_accelerator` | string · `"Ctrl+Alt+S"` [docs/core/F] | recorder accepts modifiers `Ctrl`,`Alt`,`Shift`,`Win` + key `A–Z`, `0–9`, `F1–F24` (`BH:35-48`); backend validates/registers (failure surfaces `hotkey_error`/toast) | `"Ctrl+Alt+S"` | Behavior › Hotkey combination (recorder box) |
| `auto_disable_windows_apps` | bool · `true` [docs/core] | — | `true` | Behavior › Auto-disable in Windows apps (**Windows only**, `BH:199-210`) |
| `force_enable_all_apps` | bool · `false` [docs/core] | — | `true` | Behavior › Force Smooth on All Apps (**Windows only**) |
| `language` | string · `"en"` [core] | 14 locales: `en, vi, zh, fr, de, hi, id, it, ja, ko, pt-BR, es, tr, ru` (`I:13331`; `language.*` keys, plus `language.select_label`) | `"zh"` | Sidebar footer language select / More sheet; runtime `change_language` + i18n reload |
| `theme` | enum · `"System"` [core/F] | `Light`, `System`, `Dark` | `"Dark"` | Sidebar footer 3-way segmented; More sheet |
| `show_tray_icon_state` | bool · `true` [core; live true] | — | `true` | **no UI**; backend tray icon reflects enabled state |
| `onboarding_completed_at` | int unix secs\|null · `null` [core] | — | `1797582095` | Not editable; set by onboarding; cleared by `reset_onboarding` ("Re-run setup wizard") |
| `dismissed_announcement_id` | string\|null · `null` | — | `null` | Not directly editable; announcement banner dismiss → `patchLocal` + `dismiss_announcement({id})` |

**Side effect when `auto_disable_windows_apps` is toggled OFF:** store calls `saveNow()` then `cleanupNativeDisabledApps()`, which removes auto-added disabled bindings (`"__disabled__"`) for `Notepad.exe`, `SystemSettings.exe`, `ApplicationFrameHost.exe`, `CalculatorApp.exe`, `Photos.exe`, `WinStore.App.exe` from `app_profiles` via `unassign_app_profile` (`I:13545-13552`, `I:13663-13683`).

#### Touchpad, game mode, profiles, devices, V2H

| Key | Type / default | Range / enum | Live | UI |
|---|---|---|---|---|
| `touchpad_smoothing_enabled` | bool · **conflict**: docs "On" vs core/live `false` | — | `false` | Devices › Precision touchpad › Smooth touchpad scrolling |
| `touchpad_pixel_multiplier` | number × · `1.0` [core/F] | 0.5–3 step 0.1 | `1.0` | Devices › Precision touchpad › Pixel multiplier (disabled when touchpad smoothing off? slider is shown; see TP) |
| `touchpad_acceleration_factor` | number × · `1.0` [core/F] | 0–3 step 0.1 | `1.0` | Devices › Precision touchpad › Acceleration factor (disabled when smoothing off, `TP:119`). **Native 2.0.0:** UI control removed, then the dead field/locale strings were deleted; legacy configs are migrated once at startup (value dropped). |
| `game_mode_enabled` | bool · `true` [docs/core] | — | `true` | Game mode › Auto-disable in games |
| `game_mode_known_apps` | string[] · 28 built-ins [docs/core] | editable `.exe` list; default list equals live 28 entries (§5.4) | 28 entries | Game mode › Known games chips + search/add/remove |
| `profiles` | `ScrollProfile[]` · `[]` | see §2.4 | `[]` | Apps › Scroll profiles (create/edit/delete) |
| `app_profiles` | map process→profileId\|`"__disabled__"` · `{}` | keys canonical; value profile id or sentinel | `{}` | Apps › Per-app assignments; tray profile pill |
| `monitor_profiles` | `MonitorProfile[]` · `[]` | `{device_name, friendly_name, profile_id}` | `[]` | Devices › Monitor profiles **and** Apps › Monitor profiles |
| `app_monitor_profiles` | `AppMonitorProfile[]` · `[]` | `{process_name, device_name, friendly_name, profile_id}` | `[]` | Apps › Per-app assignments (rows with monitor badge); assign dialog monitor select |
| `vertical_to_horizontal_apps` | string[] · `[]` | canonical process names; per-app V2H toggle | `[]` | Apps › Per-app assignments V2H icon button (non-monitor rows, not Disabled) |
| `device_profiles` | `DeviceProfile[]` · `[]` | see §2.5 | `[]` | Devices › Per-device profiles |
| `active_profile` | string · `"default"` [core] | profile id / `"default"` | `"default"` | **no UI**; legacy/backend active profile (V3 uses derived per-route profiles) |
| `excluded_apps` | string[] · `[]` | legacy excluded list (no UI in v1.41) | `[]` | **no UI**; superseded by `app_profiles[app]="__disabled__"`; `excluded.dialog.*` i18n is reused by app-assign dialog |
| `discrete_wheel_apps` | string[] · `[]` | backend-only (CL 1.34: route discrete-wheel apps like REAPER to whole-notch output) | `[]` | **no UI**; also: "pass raw wheel events through over discrete controls" CL 1.29 |
| `direction_sync_enabled` | bool · `false` [core] | backend-only legacy (`git` CL: wire direction_sync handlers) | `false` | **no UI** |

#### Hidden / config-only edge-scroll block

Present in live settings and the core wasm settings list, **no i18n keys and no frontend references** (`grep` over all pretty chunks + raw assets = 0 hits). Treat as backend-only/internal; preserve on disk, do not render unless product decides otherwise.

| Key | Type / default | Range (from `core`) | Live | UI |
|---|---|---|---|---|
| `edge_scroll_enabled` | bool · `false` [core/live] | — | `false` | none |
| `edge_scroll_zone_px` | number px · `40` [core/live] | 1–500 [core] | `40` | none |
| `edge_scroll_max_notches_per_sec` | number · `5.0` [core/live] | 0.1–30 [core] | `5.0` | none |
| `edge_scroll_modifier_required` | bool · `false` [core/live] | — | `false` | none |
| `edge_scroll_modifier` | string · `"Alt"` [core/live] | modifier name | `"Alt"` | none |

> Open question: whether edge scroll is reachable via an env var/CLI in v1.41 or is a dead/removed feature. No UI/CL/changelog evidence in 1.41; safe rewrite stance = parse & preserve, do not activate, keep engine hook optional.

### 2.3 Structured object schemas

**`motion_options`** (all fields optional on disk; frontend treats missing as `{}`; `core` defaults shown):

| Field | Type | Values | Default | Live | Meaning (UI copy) |
|---|---|---|---|---|---|
| `precision` | enum | `legacy`, `unit`, `twelve` | `legacy` [F/core] | `unit` | Output precision: Legacy (12) / Fine (1) / V3 (12). Fine uses 1 wheel unit; "Legacy keeps the old route; 12 units explicitly opts into V3." |
| `cancel_on_reversal` | bool | — | `false` | `false` | Responsive reversal: cancel remaining travel in the opposite direction on the affected axis. Forced on (UI checked+disabled) in Physics/Adaptive. |
| `detent_cadence` | bool | — | `false` | `false` | Detent cadence: use wheel report timing for acceleration. Forced on (UI) in Physics/Adaptive. |
| `physics` | bool | — | `false` | `false` | Engine mode flag; derived mode order: `adaptive` > `physics` > Pulse > Legacy. |
| `adaptive` | bool | — | `false` | `false` | Engine mode flag. `physics` is preserved when switching physics→adaptive (CL 1.38 fix). |
| `flick_momentum` | bool | — | `false` | `false` | Flick momentum: short accelerating detent gesture may add limited travel. Requires Physics or Adaptive; cleared when leaving them. |

**Derived engine mode (`Qn`, `S:6134-6142`) — there is NO `motion_v3_mode` setting:**
`adaptive===true` → `adaptive`; else `physics===true` → `physics`; else `animation_easing===true && easing_mode==="Pulse"` → `pulse`; else `legacy`.

**`modifier_passthrough`** (object; config-only in v1.41; onboarding writes it for Coder/Designer):

| Field | Type / default | Live | Notes |
|---|---|---|---|
| `ctrl` | bool · `false` [core/live] | `false` | Preserve Ctrl+Wheel semantics as native (zoom/app shortcut) rather than smoothing. Set `true` for Coder/Designer by onboarding. |
| `alt` | bool · `false` | `false` | Preserve Alt+Wheel semantics. Set `true` for Coder/Designer by onboarding. |
| `clear_inertia_on_press` | bool · `true` | `true` | Clear active inertia when a passed-through modifier is pressed. |

> UI has **no controls** for `modifier_passthrough`; only onboarding sets `{ctrl:true, alt:true, clear_inertia_on_press:true}` for Coder/Designer (`O:31-44`). Default is `{ctrl:false, alt:false, clear_inertia_on_press:true}` (`core`; live matches). Note `preserve_wheel_shortcuts` i18n (`settings.preserve_wheel_shortcuts.*`, "Preserve app wheel shortcuts") exists but is **unreferenced** in v1.41 JS and absent from live/core — likely an old/abandoned predecessor. Flag for backend team to confirm whether `modifier_passthrough.ctrl/alt` actually gates Ctrl/Alt passthrough in v1.41 or whether it is dead config (see §6.2).

**`DeviceProfile`** (`device_profiles[]`): keyed by `device_key` = `VID:PID` lowercased (the `id` returned by `list_input_devices`). `null` = inherit global (`devices.inherit`).

| Field | Type | Default | Exposed in UI? | Notes |
|---|---|---|---|---|
| `device_key` | string (`vid:pid`, lowercased) | — | implicit (row) | `D:37`; matched against `list_input_devices[].id` lowercased |
| `name` | string | `""` | row label (from device name) | preserves `name` on edits |
| `enabled` | bool\|null | `null` | yes: mode select `default`/`enabled`/`disabled` | `true` = Force enabled; `false` = Bypass (raw); `null` = Global default |
| `step_size_px` | number\|null | `null` | yes: slider 10–500 step 5, inherit reset | `D:431-470` |
| `speed_multiplier` | number\|null | `null` | yes: slider 0.2–4 step 0.1; values within ±0.01 of 1 collapse to `null` (inherit) | `D:374-420` |
| `animation_time_ms` | number\|null | `null` | **no** (schema only) | `D:42` default-init |
| `reverse_wheel_direction` | bool\|null | `null` | yes: select inherit/normal/inverted | `D:476-508` |
| `horizontal_smoothness` | bool\|null | `null` | **no** (schema only) | `D:44` |
| `high_res_threshold` | number\|null | `null` | **no** (schema only) | range 1–120 [core]; device-only, not global |
| `high_res_soft_knee_boost` | number\|null | `null` | **no** (schema only) | range 0–4 [core] |
| `high_res_grab_grace_ms` | number\|null | `null` | **no** (schema only) | range 0–2000 [core] (global UI max 1000) |

A device row whose fields are all `null`/default is removed (`se()`, `D:50-63`). Disconnected devices with saved profiles remain listed as "Disconnected" until removed (`D:109-125`, `device_profiles.disconnected`).

**`MonitorProfile`**: `{device_name: string, friendly_name: string, profile_id: string}`. Display device name comes from `list_monitors()` (`device_name`, `friendly_name`, `rect{left,top,right,bottom}`); setting `__global__` removes the entry (`MP:66-82`). UI skips the card entirely if `list_monitors()` returns empty.

**`AppMonitorProfile`**: `{process_name, device_name, friendly_name, profile_id}`; `process_name` canonical; `assign_app_profile` with `deviceName`+`friendlyName` creates/replaces it; `unassign_app_profile(process, deviceName)` removes it.

### 2.4 `ScrollProfile` (global profiles) — 22 fields

Profile editor exposes: name; base motion sliders; Engine V3 panel (`rf`); A/B (`Gu`) on Windows; physics/adaptive Preview; easing toggle+mode; direction/horizontal/shift/wheel-output/zoom/zoom-sensitivity/V2H/coast-brake/max-speed/high-res. Profile defaults from `core` (`ScrollProfile::default`, mirrors Tauri `ScrollProfile` comments) — field values that the UI shows with fallbacks:

| Field | Default | Range / enum | Editor control |
|---|---|---|---|
| `id` | generated (backend `create_profile`) | string | not editable |
| `name` | `""` (required, trimmed non-empty; `profiles.name_required`) | text input (`profile-name`) | "Profile name" |
| `step_size_px` | `144` | 10–500 step 5 | slider |
| `animation_time_ms` | `220` | 50–1500 step 10 | slider |
| `max_velocity` | `20` | 5–50 step 1 | slider |
| `acceleration_max` | `10` | 1–20 step 1 | slider |
| `tail_to_head_ratio` | `5` | 1–20 step 1 | slider |
| `animation_easing` | `true` | bool; disabled when profile `physics`/`adaptive` | switch |
| `easing_mode` | `QuinticOut` | `ExponentialOut/CubicOut/QuinticOut/Linear/Pulse`; disabled when physics/adaptive | select |
| `motion_options` | `{}` | §2.3 | V3 panel (`rf`) |
| `reverse_wheel_direction` | `false` | bool | switch |
| `horizontal_smoothness` | `false` | bool | switch |
| `shift_wheel_behavior` | `Preserve` | `Preserve`/`ConvertToHorizontal` | switch ("Convert Shift + Wheel to horizontal") |
| `wheel_output_mode` | `SmoothPulses` | `SmoothPulses`/`PreserveWholeNotches`/`Raw` | select; non-SmoothPulses disables V3 panel in profile editor |
| `smooth_zoom` | `false` | bool | switch |
| `zoom_invert` | `false` | bool | switch |
| `zoom_sensitivity` | `1.0` | 0.25–4 step 0.25 | slider (profile only) |
| `vertical_to_horizontal` | `false` | bool | switch ("Vertical to horizontal") |
| `coast_brake_on_reversal` | `false` | bool | switch |
| `max_speed_px_s` | `null` | `null` / 600–24000 step 200 (enable sets 4800) | switch + slider |
| `high_res_soft_knee_boost` | `0.0` | 0–4 step 0.1 | slider |
| `high_res_grab_grace_ms` | `0` | 0–1000 step 25 | slider |

**Managed by backend/store, not edited in the editor:** profile creation `create_profile({name})` returns the new profile (`P:634`); editor save `update_profile({profile})`; delete `delete_profile({profileId})`. `profiles` list shows assignment count (`profiles.assigned_to`/`_plural`/`unassigned`); delete is blocked/warned when assigned (CL/store error `errors.profile_in_use(_plural)`; UI confirm copy `profiles.delete_confirm(_desc)` says unassign first). Applying a preset from the profile editor (`profiles.apply_preset` → popover/confirm? see `P:103-152`, `P:580-590`) overwrites only `step_size_px`, `animation_time_ms`, `max_velocity`, `acceleration_max` with confirmation title/body/action. "Suggested for category" (`profiles.suggest.*`) creates a profile named `"{category_label} (auto)"` from suggestion data.

### 2.5 Profile-related maps

- `profiles: ScrollProfile[]` — named custom profiles. `active_profile` ignored in v1.41 UI.
- `app_profiles: { [canonicalProcess]: profileId | "__disabled__" }`; `"__disabled__"` = Disabled (pass-through), i.e. skip smoothing/raw.
- `monitor_profiles: MonitorProfile[]`; `"__global__"` is a UI sentinel only (never persisted; maps to removing the entry).
- `app_monitor_profiles: AppMonitorProfile[]`; UI sentinel `"__all__"` for "All monitors" → app-level binding; `"__disabled__"` as profile id → disable on that app+monitor.
- `vertical_to_horizontal_apps: string[]` — canonical process names mapped vertical wheel → horizontal.
- `device_profiles`, `game_mode_known_apps`, `excluded_apps`, `discrete_wheel_apps` as above.

### 2.6 What is *not* in the live file / not in v1.41 UI

- `preserve_wheel_shortcuts` (i18n title/desc only) — absent from live settings and `core`; no JS reference; do not implement UI unless backend says it is read.
- `high_res_threshold` — only in `DeviceProfile` (`D:44`); not global, not live.
- `motion_v3_mode`, `smooth_zoom` per-app override beyond profiles, `edge_scroll` UI, `modifier_passthrough` UI, `discrete_wheel_apps` UI, `excluded_apps` UI: do not exist.
- `tabs.stats` / `stats.*` UI: hidden; `stats.json` still written by backend.
- `excluded.*` i18n keys: legacy strings, but `excluded.dialog.{filter,scanning,no_match,manual,manual_button,cancel}` are actively reused by the app-assign dialog.


---

## 3. Tabs, sidebar, and exact UI labels (en + zh)

### 3.1 Window shell and navigation

The Settings window is a React SPA (`SettingsPage`/`Gf`, `S:8673-8919`) rendered at `h-[100dvh]`; the desktop layout is a fixed `w-56` left sidebar + `main` content scroll area; mobile (`< md`) swaps to a header + bottom tab bar + "More" sheet. There is **no custom title bar / min-max-close chrome** in the frontend (OS decorations; `WindowChrome` only injects a macOS drag overlay). Close button hides to tray (backend/CH 0.1.0); only tray Quit / forced-update Quit calls `quit_app`.

**Desktop sidebar** (`S:4425-4485`, `S:4520-4575`, `S:4586-4750`):
- Brand/group headings: `layout.nav_primary` = **Tuning** / **调节**; `layout.nav_system` = **Rules & System** / **规则与系统**.
- Group 1 (Tuning): `tabs.scroll.label`, `tabs.advanced.label`, `tabs.devices.label`.
- Group 2 (Rules & System): `tabs.apps.label`, `tabs.gamemode.label`, `tabs.behavior.label`, `tabs.about.label`.
- `nav` aria-label = `sidebar.tabs_aria` **Settings tabs** / **设置标签页**.
- Footer (bottom, `border-t`): Buy Me a Coffee button (`support.buy_me_a_coffee` **Buy me a coffee** / **请我喝杯咖啡**, yellow `#FFDD00`, hidden when `is_trusted_device` is truthy; clicking opens `https://buymeacoffee.com/smoothscroll`); 3-way theme segmented control (icons + `title`/`aria-label` = `settings.theme.Light` **Light** / **浅色**, `settings.theme.System` **System** / **跟随系统**, `settings.theme.Dark` **Dark** / **深色**; order Light, System, Dark); language combobox (`aria-label` = `section.language` **Language** / **语言**; rows show flag-like glyph + `language.<code>`; 14 locales); version label `v{app_version}` (hidden until fetched).
- Tabs are lazy-loaded with Suspense skeleton; switching plays forward/backward slide animation. Initial tab = `?section=` query or `scroll`; only the legacy value `excluded-apps` maps to `apps` — every other value (including tab ids like `apps`, `advanced`) is ignored and falls back to `scroll` (`Yf`/`Ki`, `S:8664-8671`). Runtime `navigate-to` event payload goes through the same mapping. **Bug/limitation to fix or preserve consciously in the rewrite:** deep-linking / tray navigation only works for `"excluded-apps"`; `navigate_to({section})` command is unused.

**Mobile navigation** (`S:5128-5490`):
- Sticky header: green status dot + **SmoothScroll**; right pill toggle shows `tray.status_on` **ON** / **开** or `tray.status_off` **OFF** / **关** (`aria-label` = `app.tagline_on` / `app.tagline_off`), same enabled toggle as master switch.
- Bottom bar: 4 tabs + More: `scroll`, `advanced`, `apps`, `behavior`, and `layout.more` **More** / **更多** (5-column grid, 0.5rem indicator).
- More sheet title `layout.more_menu_title` **Menu & preferences** / **菜单与偏好设置**; contains the remaining tabs (`devices`, `gamemode`, `about`), theme segmented, language combobox, BMC button (always shown in sheet), version. The `layout.retry` **Try again** / **重试** button appears on settings load error.

**Tab metadata (exact i18n):**

| Tab key | Sidebar label (en / zh) | Page title (en / zh) | Page description (en / zh) | Group / mobile | Content rendered |
|---|---|---|---|---|---|
| `scroll` | Scroll / 滚动 | Scroll / 滚动 | Turn smooth scrolling on and pick how it feels. / 开启平滑滚动并选择你喜欢的手感。 | Tuning / bottom | battery hint + master switch card + 9 presets + Reverse direction (`S:5698-5788`) |
| `advanced` | Advanced / 高级 | Advanced / 高级 | Fine-tune scroll distance, speed, easing, direction, and zoom. / 微调滚动距离、速度、缓动曲线、方向和缩放。 | Tuning / bottom | `AdvancedScrollSection` + Animation (incl. V3/pacing/A-B) + Direction |
| `devices` | Devices / 设备 | Input devices / 输入设备 | Keyboard and touchpad smoothing. / 键盘和触控板平滑。 | Tuning / More sheet | Touchpad → Per-device profiles → Monitor profiles |
| `apps` | Apps / 应用 | Per-app / 按应用 | Profiles and exclusions tailored to specific applications. / 针对特定应用的配置和排除项。 | Rules & System / bottom | wide 2-col: left Per-app assignments; right Scroll profiles + Monitor profiles |
| `gamemode` | Game mode / 游戏模式 | Game mode / 游戏模式 | Auto-disable smooth scrolling for known games. / 为已知游戏自动禁用平滑滚动。 | Rules & System / More sheet | GameModeSection card |
| `behavior` | Behavior / 行为 | Behavior / 行为 | App behavior, hotkeys, and reduce-motion. / 应用行为、热键和减少动画。 | Rules & System / bottom | BehaviorSection card |
| `about` | About / 关于 | About / 关于 | Version, updates, and logs. / 版本、更新和日志。 | Rules & System / More sheet | wide 2-col: left About card; right Support card + Backup & restore |
| `stats` | Stats / 统计 | Scroll Statistics / 滚动统计 | Daily scroll analytics and per-app breakdown. / 每日滚动分析和按应用细分。 | **not rendered in v1.41** | hidden; no component; `get_daily_stats` unused (§4.6) |

Every tab page renders `<AnnouncementBanner variant="settings" />` at the top of its scroll area before content (`S:7963`).

### 3.2 Scroll tab

Content order: (optional) battery hint → master card. **Battery hint** (`Sf`, `S:8187-8230`): visible only when `navigator.getBattery()` reports `level <= 0.2` and not charging; amber status row with `battery.low_hint` **Battery is low. Smooth scrolling adds a small CPU cost — consider turning it off temporarily.** / **电量较低。平滑滚动会增加少量 CPU 开销 — 可以考虑暂时关闭。** (uses `levelchange`/`chargingchange`).

**Master card** (`Su`, `S:5698-5788`), one rounded card:
- Title/status: green dot + **SmoothScroll** (`app.title`, hardcoded same in all locales); subline `app.tagline_on` **Smooth scrolling is active** / **平滑滚动已启用** or `app.tagline_off` **Native scrolling is active** / **正在使用系统原生滚动**; right switch `id="enabled-toggle"`, `aria-label` = `app.title`; toggles optimistic local `enabled` + `set_enabled`; reverts on failure; listens to `enabled-changed`.
- Divider → **Presets grid** (`Nu`, `S:5548-5652`): 2 cols mobile / 3 cols desktop; 9 preset buttons; selected = exact equality on `(step_size_px, animation_time_ms, max_velocity, acceleration_max)`. Each button `aria-pressed`, `aria-label` = `presets.<id>`, `aria-describedby` = description id; shows `presets.<id>` + `presets.<id>_desc`. Click = `patch(Ai[id])` + `saveNow()`. When no preset matches, a row shows `presets.custom` **Custom settings** / **自定义设置** + button `presets.custom_hint` **Adjust in {{tab}}** / **在{{tab}}中调整** (tab = `tabs.advanced.label` = Advanced/高级) that navigates to Advanced.
  - Full preset table (labels, descriptions, values) is in **§5.3**. Note: all 9 render; landing docs say "six presets" (stale/conflict).
- Divider → **Reverse direction** row: `settings.reverse_wheel.title` **Reverse direction** / **反向滚动**; desc `settings.reverse_wheel.desc` **Invert the scroll direction (natural-style)** / **反转滚动方向（自然滚动）**; switch `id="reverse-wheel"`, `reverse_wheel_direction`.

### 3.3 Advanced tab

Three cards in order: **Advanced scroll** (`section.advanced_scroll` **Advanced scroll** / **高级滚动**), **Animation** (`section.animation` **Animation** / **动画**), **Direction** (`section.direction` **Direction** / **方向**). Every slider/number row has a reset-to-default icon button (tooltip/`aria-label` = `settings.reset_to_default` **Reset to default** / **恢复默认值**) when the value differs from the backend defaults; sliders show a trailing value and sometimes a `feel.*` word.

#### 3.3.1 Advanced scroll card (`A:55-391`)

| Order | Control (id) | Title i18n / en / zh | Description i18n / en / zh | Type, current/default, range, trailing |
|---|---|---|---|---|
| 1 | Step size (`step-size`) | `settings.step_size.title` Step size / 步长 | `settings.step_size.desc` Pixels scrolled per wheel notch / 每次滚轮档位的像素数 | slider 10–500 step 5; `step_size_px`; default 144, live 120; trailing `${px}px · ${feel.step.*}` (`<90` fine/细腻; `<160` standard/标准; `<220` bold/强劲; else huge/巨幅) |
| 2 | Animation time (`anim-time`) | `settings.anim_time.title` Animation time / 动画时长 | `settings.anim_time.desc` How long each scroll movement lasts / 每次滚动持续多久 | slider 50–1500 step 10; `animation_time_ms`; default 220, live 360; trailing `${ms}ms · ${feel.anim.*}` (`<150` snappy/迅捷; `<=300` balanced/平衡; `<=600` glide/滑行; else dreamy/梦幻) |
| 3 | Max acceleration (`accel-max`) | `settings.accel_max.title` Max acceleration / 最大加速倍数 | `settings.accel_max.desc` Cap on the acceleration multiplier / 加速倍数的上限 | slider 1–20 step 1; `acceleration_max`; default 10, live 7; trailing `${x}x · ${feel.accel.*}` (`<=2` flat/平直; `<=6` gentle/柔和; `<=12` responsive/灵敏; else aggressive/激进) |
| 4 | Max velocity (`max-velocity`) | `settings.max_velocity.title` Max velocity / 最大速度 | `settings.max_velocity.desc` Maximum scroll speed before acceleration reaches its peak / 加速度达到峰值前的最大滚动速度 | slider 5–50 step 1; `max_velocity`; default 20, live 15; trailing raw number |
| 5 | Tail to head ratio (`tail-ratio`) | `settings.tail_ratio.title` Tail to head ratio / 尾首比例 | `settings.tail_ratio.desc` Higher values give a sharper ease-out curve / 数值越高曲线下降越陡 | slider 1–20 step 1; `tail_to_head_ratio`; default 5, live 3 |
| 6 | Wheel compatibility (`wheel-output-mode`) | `settings.wheel_output_mode.title` Wheel compatibility / 滚轮兼容性 | `settings.wheel_output_mode.desc` Choose smooth pulses, whole wheel steps, or native input / 选择平滑脉冲、整格滚轮步进或原生输入 | select; `wheel_output_mode`; values/labels: `SmoothPulses` → `settings.wheel_output_mode.smooth` **Smooth pulses** / **平滑脉冲**; `PreserveWholeNotches` → `.notches` **Preserve whole wheel steps** / **保留整格滚轮步进**; `Raw` → `.raw` **Native/raw** / **原生/原始**; default SmoothPulses, live SmoothPulses |
| 7 | Coast brake (`coast-brake`) | `settings.coast_brake.title` Coast brake on reversal / 反向滚动惯性制动 | `settings.coast_brake.desc` Stop active coasting momentum cleanly when reversing wheel direction after a brief pause / 短暂停顿后反向滚动时干脆地清除残留惯性 | switch; `coast_brake_on_reversal`; default/live false |
| 8 | Max output speed cap (`max-speed-cap-toggle`) | `settings.max_speed_cap.title` Max output speed cap / 最大输出速度上限 | `settings.max_speed_cap.desc` Cap peak smoothed scroll speed and decelerate smoothly above the ceiling / 限制峰值滚动速度并在超过上限时平滑减速 | switch (off = `null`, label `settings.max_speed_cap.unlimited` **Unlimited** / **无限制**; on sets `max_speed_px_s = 4800`) + slider 600–24000 step 200; trailing `${round(px)} px/s`; default/live `null` |
| 9 | High-res soft-knee boost (`high-res-soft-knee`) | `settings.high_res_soft_knee.title` High-res soft-knee boost / 高分辨率软拐点增益 | `settings.high_res_soft_knee.desc` Keep micro-movements 1:1 while smoothly boosting fast flicks on high-resolution mice / 保持微调 1:1 精度，同时平滑增强快速拨动 | slider 0–4 step 0.1; `high_res_soft_knee_boost`; default/live 0.0; trailing `x.x` + `x` |
| 10 | High-res stop grace (`high-res-grab-grace`) | `settings.high_res_grab_grace.title` High-res stop grace / 高分辨率停止缓冲 | `settings.high_res_grab_grace.desc` Drain residual coast tail cleanly when lifting off a high-resolution wheel / 高分辨率滚轮停下时平滑收敛残留惯性 | slider 0–1000 step 25; `high_res_grab_grace_ms`; default/live 0; trailing `${ms}ms` |
| 11 | Screen-span normalization (`screen-span-scale`) | `settings.screen_span_scale.title` Screen-span normalization / 屏幕高度比例缩放 | `settings.screen_span_scale.desc` Scale scroll step distance proportionally to display height / 按显示器高度等比例缩放每次滚动步长 | switch; `screen_span_scale`; default/live false |
| 12 | Precise scroll multiplier (`precise-scroll-mult`) | `settings.precise_scroll_mult.title` Precise scroll multiplier / 精细滚动倍率 | `settings.precise_scroll_mult.desc` Speed factor when holding the precision modifier / 按住精细修饰键时的速度倍率 | slider 0.05–1 step 0.05; `precise_scroll_multiplier`; default/live 0.35; trailing `x.xx` + `x` |
| 13 | Quick scroll multiplier (`quick-scroll-mult`) | `settings.quick_scroll_mult.title` Quick scroll multiplier / 快速滚动倍率 | `settings.quick_scroll_mult.desc` Speed factor when holding the quick-scroll modifier / 按住快速修饰键时的速度倍率 | slider 1–10 step 0.1; `quick_scroll_multiplier`; default/live 2.5; trailing `x.x` + `x` |
| 14 | Quick scroll modifier (`quick-scroll-modifier`) | `settings.quick_scroll_modifier.title` Quick scroll modifier / 快速滚动修饰键 | `settings.quick_scroll_modifier.desc` Modifier key held to apply the quick-scroll multiplier / 按住以应用快速滚动倍率的修饰键 | select; `quick_scroll_modifier`; values/labels: `none` `settings.quick_scroll_modifier.none` **None (disabled)** / **无 (已禁用)**; `ctrl` **Ctrl** / **Ctrl** (untranslated); `alt` **Alt**; `shift` **Shift**; `ctrl_alt` **Ctrl + Alt**; default/live `none` |

#### 3.3.2 Animation card (`of`, `S:6949-7071`)

Base rows:
1. **Smooth easing** (`easing-toggle`): `settings.easing_toggle.title` **Smooth easing** / **平滑缓动**; desc **Apply easing curve to each scroll movement** / **为每次滚动施加缓动曲线**; switch `animation_easing`; default/live true; **disabled** when `motion_options.physics || motion_options.adaptive` (Physics/Adaptive override easing).
2. **Easing curve** (`easing-mode`): `settings.easing_curve.title` **Easing curve** / **缓动曲线**; desc **Shape of the deceleration curve** / **减速曲线的形状**; select `easing_mode`; options and labels:
   - `ExponentialOut` → `settings.easing_curve.ExponentialOut` **Exponential Out** / **指数 Out**
   - `CubicOut` → **Cubic Out** / **三次 Out**
   - `QuinticOut` → **Quintic Out (default)** / **五次 Out（默认）**
   - `Linear` → **Linear** / **线性**
   - `Pulse` → `settings.easing_curve.Pulse` **Pulse (Windows)** / **Pulse（Windows）** on Windows; else `settings.easing_curve.PulseCrossPlatform` **Pulse** / **Pulse**
   - Default QuinticOut, live `Pulse`; disabled in Physics/Adaptive.
3. **Easing preview** (`Au`, `S:5847-5940`): row label `settings.easing_curve.preview` **Preview** / **预览**; an animated canvas/SVG curve demo driven by `easing_mode`, `tail_to_head_ratio`, `animation_easing`; hidden when Physics/Adaptive. (Pure visual; not required for engine parity, nice-to-have.)
4. Bordered sub-box containing, top→bottom: Safety mode switch → Engine V3 panel → Compositor/VSync pacing (Windows only) → A/B comparison (Windows only) → Preview disclosure when Physics/Adaptive. **Detailed in §3.4.**

#### 3.3.3 Direction card (`cf`, `S:7086-7148`)

| Order | Control (id) | Title (en / zh) | Description (en / zh) | Setting / behavior |
|---|---|---|---|---|
| 1 | Animation time (`animation-time-enabled`) | `settings.anim_time.title` Animation time / 动画时长 | `settings.anim_time.desc` How long each scroll movement lasts / 每次滚动持续多久 | switch `animation_time_enabled`; default/live true; when false the V3 panel is disabled; also gate on V3 incompatible notice |
| 2 | Smooth horizontal wheel (`horizontal-smoothness`) | `settings.horizontal_smoothness.title` Smooth horizontal wheel / 平滑横向滚轮 | `settings.horizontal_smoothness.desc` Apply smoothing to physical horizontal or tilt-wheel input / 对物理横向输入或倾斜滚轮输入应用平滑 | switch `horizontal_smoothness`; default false [docs/CL 1.34], live true |
| 3 | Convert Shift + Wheel to horizontal (`shift-wheel-conversion`) | `settings.shift_wheel_conversion.title` Convert Shift + Wheel to horizontal / 将 Shift + 滚轮转换为横向滚动 | `settings.shift_wheel_conversion.desc` Explicitly remap vertical Shift + Wheel to horizontal scrolling / 明确将纵向 Shift + 滚轮重新映射为横向滚动 | switch; checked iff `shift_wheel_behavior === "ConvertToHorizontal"`; on → `"ConvertToHorizontal"`, off → `"Preserve"`; default Preserve [docs "Off"], live ConvertToHorizontal |
| 4 | Invert horizontal direction (`horizontal-invert`) | `settings.horizontal_invert.title` Invert horizontal direction / 反转水平滚动方向 | `settings.horizontal_invert.desc` Flip the direction of horizontal scrolling / 反转水平滚动的方向 | switch `horizontal_invert`; default/live false |
| 5 | Smooth zoom (`smooth-zoom`) | `settings.smooth_zoom.title` Smooth zoom / 平滑缩放 | `settings.smooth_zoom.desc` Apply smoothing to Ctrl+Wheel zoom in design apps / 为设计软件中的 Ctrl+滚轮缩放应用平滑效果 | switch `smooth_zoom`; fallback false; default/live false |
| 6 | Invert zoom direction (`zoom-invert`) | `settings.zoom_invert.title` Invert zoom direction / 反转缩放方向 | `settings.zoom_invert.desc` Scroll up to zoom out / 向上滚动以缩小 | switch `zoom_invert`; fallback false; default/live false |

### 3.4 Engine V3 area (Advanced › Animation)

**Placement/order:** inside the Animation card's rounded sub-box (`border bg-muted/20`), after the easing preview (`S:7026-7066`). DOM order: safety switch (above the V3 heading), V3 panel (`rf`), pacing `sf`, A/B `Gu`, physics/adaptive preview `ef`. The area is **not** a separate tab. Windows gating: `isWindows` (= `!isLinux && !isMac && (/Windows/i.test(UA))`); pacing and A/B render only on Windows; elsewhere the description uses `motion_v3.description_cross_platform`.

#### 3.4.1 Safety mode (global)

| Element | i18n key | en | zh (actual) |
|---|---|---|---|
| Switch label | `motion_v3.suspend` | Safety mode · Legacy everywhere | Safety mode · Legacy everywhere *(untranslated)* |
| Switch description | `motion_v3.suspend_desc` | Temporarily suspend all V3 motion, including app and monitor profiles, while retaining your choices. Compositor pacing returns to the legacy timer after restart. | same English (untranslated) |
| Active status (`role="status"`, only when on) | `motion_v3.suspend_active` | Safety mode is active. Engine V3 choices below are saved preferences, not active native motion. A/B remains an independent simulation. Pulse falls back to QuinticOut. | same English |

- Setting: `suspend_v3_motion` (bool, default false, live false), `id="suspend-v3-motion"`. Global only — never stored in profiles; profile editor only displays `motion_v3.suspend_active` status text when the global flag is on (`P:315`). No restart prompt on the switch itself; pacing copy mentions restart.
- Effect (from copy + engine contract): while true, all V3 motion (global + app/monitor profiles) falls back to Legacy; saved V3 preferences remain untouched; Pulse falls back to QuinticOut; compositor pacing returns to legacy timer after restart; A/B simulation still works independently (A/B clone forces `suspend_v3_motion:false`).

#### 3.4.2 Engine V3 panel (`rf`, `S:6755-6865`)

Header: `motion_v3.title` **Engine V3** / **引擎 V3**; description `motion_v3.description` on Windows (**Choose a motion engine and optional precision controls. Existing defaults are unchanged; these options apply to supported Windows continuous wheel routes only.**) or `motion_v3.description_cross_platform` off Windows (**…supported continuous wheel routes.** / zh: 选择运动引擎与可选精度控制。现有默认值保持不变；这些选项适用于受支持的连续滚轮路径。).

**Incompatible notice** (`motion_v3.incompatible`, shown when the panel is disabled): **This route uses a legacy scheduler, instant scrolling or compatibility output. V3 motion is inactive.** / **此路径使用旧版调度器、即时滚动或兼容输出，V3 运动未启用。** Disabled condition (global): `engine_timing === "legacy"` **or** `animation_time_enabled === false` **or** (`wheel_output_mode != null && wheel_output_mode !== "SmoothPulses"`). Note `wheel_output_mode == null` does **not** disable globally.

| Control | Setting | i18n keys (en / zh) | Type / options / behavior |
|---|---|---|---|
| Motion engine | derived from `motion_options` + `easing_mode`/`animation_easing` (no mode field) | `motion_v3.mode` Motion engine / Motion engine; `motion_v3.mode_desc` Choose the base algorithm; additional options are independent. / same; options: `motion_v3.mode_legacy` **Legacy**, `mode_pulse` **Pulse**, `mode_physics` **Physics**, `mode_adaptive` **Adaptive** (all English in zh) | select `id="motion-v3-engine"`, value = derived `Qn(fields)`; disabled when incompatible. On change (`v`, `S:6770-6782`): **pulse** → `easing_mode="Pulse"`, `animation_easing=true`, clears physics/adaptive/flick; **physics** → `physics=true`, `adaptive=false`, keeps `flick_momentum` only if it was already true, leaves easing untouched; **adaptive** → `adaptive=true`, preserves saved `physics` (CL 1.38 fix), keeps `flick_momentum`; **legacy** → clears physics/adaptive/flick, and if `easing_mode==="Pulse"` rewrites it to `"QuinticOut"`, leaves `animation_easing`; all branches preserve `precision`/`cancel_on_reversal`/`detent_cadence` (`...c`). |
| Mode note (when not legacy, read-only `<p>`) | — | `motion_v3.pulse_desc` **Normalized Pulse easing shapes the beginning and end of wheel motion.**; physics: `settings.easing_curve.PhysicsDescription` **Native Windows motion with bounded rolling and settling. Overrides the easing curve while enabled.** (or `PhysicsDescriptionCrossPlatform` off Windows); adaptive: `settings.easing_curve.AdaptiveDescription` **Uses Pulse for isolated or slow detents and Physics for rolling or high-resolution input. Applies to supported Windows routes only.** (or `AdaptiveDescriptionCrossPlatform`) | All zh translated for Physics/Adaptive in `settings.*`; `motion_v3.pulse_desc` English. |
| Output precision | `motion_options.precision` | `motion_v3.precision` Output precision / same; `motion_v3.precision_desc` **Fine output uses 1 wheel unit; some apps require larger pulses. Legacy keeps the old route; 12 units explicitly opts into V3.** / same; options: `precision_legacy` **Legacy (12)**, `precision_fine` **Fine (1)**, `precision_explicit` **V3 (12)** | select `id="motion-v3-precision"`; values `legacy` / `unit` / `twelve`; display fallback `"legacy"`; disabled when incompatible. Writes `patch({motion_options: {...current, precision}})` (does not touch mode flags). |
| Responsive reversal | `motion_options.cancel_on_reversal` | `motion_v3.reversal` Responsive reversal / same; `motion_v3.reversal_desc` **Cancel remaining travel in the opposite direction on the affected axis. Always on in Physics and Adaptive.** / zh actual: **Cancel unpaid travel in the opposite direction on the affected axis.** (stale, drops the always-on sentence) | switch `id="motion-v3-reversal"`; checked = `(physics or adaptive) or saved`; disabled = incompatible or physics or adaptive; changing writes `cancel_on_reversal` (when forced-on in physics/adaptive the saved boolean is *not* rewritten). |
| Detent cadence | `motion_options.detent_cadence` | `motion_v3.cadence` Detent cadence / same; `motion_v3.cadence_desc` **Use wheel report timing for acceleration. Physics and Adaptive already use cadence.** | switch `id="motion-v3-cadence"`; checked = `(physics or adaptive) or saved`; disabled = incompatible or physics or adaptive; writes `detent_cadence`. |
| Flick momentum | `motion_options.flick_momentum` | `settings.easing_curve.Flick` **Flick momentum** / **快速拨动惯性**; `settings.easing_curve.FlickDescription` **A short accelerating detent gesture may add limited travel. Requires Physics or Adaptive.** / **短促加速的滚轮手势可增加有限距离。需要启用物理运动或自适应模式。** | switch `id="motion-v3-flick"`; checked = `(physics or adaptive) and saved`; disabled = incompatible or !(physics or adaptive); writes `{...current, flick_momentum}`. |
| "Use legacy motion" reset button | resets `motion_options` to `{}`; if `easing_mode === "Pulse"` sets `QuinticOut`; in global Animation card also sets `compositor_pacing=false` (`resetExtra` + `onReset`); in profile editor does not touch pacing | `settings.easing_curve.LegacyMotion` **Use legacy motion** / **使用传统运动** | outline button; rendered when any non-default V3 choice is set (`derived mode != legacy` or precision unit/twelve or any of cancel_on_reversal/detent_cadence/physics/adaptive/flick_momentum) **or** `compositor_pacing` is on (global only). |

**Derived mode / no separate mode key:** `adaptive:true → adaptive`; else `physics:true → physics`; else `animation_easing && easing_mode==="Pulse" → pulse`; else `legacy`. Selecting Physics/Adaptive disables Smooth easing + Easing curve (they override easing); selecting Pulse turns easing on and sets curve to Pulse. Selecting Legacy while curve is Pulse rewrites the curve to QuinticOut but leaves precision/reversal/cadence/momentum-less saved options intact.

#### 3.4.3 Compositor / VSync pacing (`sf`, `S:6866-6948`; Windows only)

- Row title: `motion_v3.pacing` **Compositor / VSync** / same (English); desc: `motion_v3.pacing_desc` **Use Windows compositor pacing with automatic timer fallback. Quit and reopen the app to apply.** / **使用 Windows 合成器节拍，不可用时自动回退到计时器。切换后立即生效。**; switch `id="motion-pacing"` writes `compositor_pacing` (default false; live true).
- Disabled when: `suspend_v3_motion` true, **or** status `supported === false`, **or** status `environment_override === true`.
- Status strip (`role="status"`): label `motion_v3.pacing_status` **Active pacing worker** / same + `: ` + `<strong>` `motion_v3.worker_<worker>`; fallback when status unavailable = `motion_v3.worker_unknown` **Unavailable** / same. Worker label keys: `worker_legacy` **Legacy timer**; `worker_compositor-aware` **Compositor-aware**; `worker_legacy-fallback` **Legacy fallback**; `worker_initializing` **Initializing**; `worker_unknown` **Unavailable** (all English in zh).
- **Refresh** button `motion_v3.refresh` **Refresh** / same — re-runs `get_motion_pacing_status()`; also auto-fetched on mount and window `focus`.
- Extra status lines:
  - if `status.environment_override`: `motion_v3.environment_override` **A launch environment override controls pacing; the saved choice is not active.** / same.
  - else if `status && ((compositor_pacing && !suspend_v3_motion) !== status.startup_requested)`: `motion_v3.restart_required` **Saved choice differs from startup. Quit and reopen to apply.** / same.
- If `get_motion_pacing_status()` fails, `status = null`: worker shows "Unavailable", and both the env-override and restart-required notes are suppressed (`o &&` guard).

#### 3.4.4 A/B motion comparison (`Gu`/`Yu`, `S:6204-6570`; Windows only)

- Collapsible `<details>`: summary chevron + `motion_v3.compare` **A/B motion comparison** / same (English). Mounted only when open; shown in global Animation card and in the profile editor (with unsaved profile state). Not gated by `suspend_v3_motion` or incompatible route (always available on Windows when rendered).
- Description: `motion_v3.compare_desc` **Same simulated wheel input and speed settings, at a logical 120 Hz. Visual travel uses a shared scale. A Legacy side uses the current non-Pulse curve (QuinticOut if Pulse was selected). Native hooks, app compatibility and display pacing are not measured. No settings are saved.** / same English text (untranslated).
- Controls:
  - Side A select: label `motion_v3.side_a` **A · Reference**; default `"legacy"`; options `legacy/pulse/physics/adaptive` (`motion_v3.mode_*`).
  - Side B select: label `motion_v3.side_b` **B · Candidate**; default = current derived mode if non-legacy, else `"adaptive"`; same options.
  - Scenario select: label `motion_v3.scenario` **Input scenario**; options `single` → `motion_v3.demo_single` **Single detent**, `rolling` → `demo_rolling` **Repeated scrolling** (default), `reversal` → `demo_reversal` **Direction reversal**, `flick` → `demo_flick` **Accelerating flick** (all English in zh).
  - Checkbox: `motion_v3.include_advanced` **Include current V3 precision, reversal, cadence and momentum on non-Legacy sides**; default off.
  - Buttons: `motion_v3.play` **Play comparison**; `motion_v3.reset_preview` **Reset preview**.
- Output: two preview panes labelled with the chosen modes (`motion_v3.mode_*`), each 16-row strip (0..15, 24px rows, viewport `h-28`, offset `top-[-96px]`, shared 96px translation scale over max |position|, clamped ≥120) + metrics:
  - `motion_v3.first_output` **First output** — `firstMs.toFixed(1) + " ms"` or `—`
  - `motion_v3.settle` **Settle** — `settleMs.toFixed(1) + " ms"` or `—`
  - `motion_v3.net_units` **Net wheel units** — raw `units` (sum of `step(s)[0]` outputs) or `—`
  - error alert: `motion_v3.compare_error` **Could not initialize the comparison. Try again.** / same.
- **Implementation:** pure frontend WASM simulation — loads `assets/smoothscroll_core_bg-DtO-eeSG.wasm` (`Xn` → `Hu`), builds two `SmoothEngine` instances from `JSON.stringify(as(settings, side, includeAdvanced))`; calls `on_wheel(delta, at)`, `step(ms)`, `has_pending_work()`, `free()`. **No backend command, no persistence.** (For the native rewrite this can become an in-process engine call; the contract is the same metrics.)
- Input scripts (`Vu`): all deltas are ±120 wheel units. `single`: one at 0 ms. `flick`: 0, 60, 100, 120 ms. `reversal`: −120 at 0, 50, 100, 150 ms then +120 at 200, 250, 300, 350 ms. `rolling`: 12 events at 0, 50, …, 550 ms.
- Sim loop (`cs`): 120 Hz (`1000/120` ms) for up to 960 steps (8 s); dispatch due events at their timestamps; each step `step(1000/120)`; `firstMs` = time of first non-zero output; `settleMs` = time of idle after last event (null → "—" if still pending at 8 s); `units` = cumulative sum.
- `as()` clone rules: `engine_timing:"windows"`, `suspend_v3_motion:false`, `animation_time_enabled:true`, `wheel_output_mode:"SmoothPulses"`; Pulse side → `easing_mode:"Pulse"`, `animation_easing:true`; Legacy side → `motion_options:{}` and `easing_mode` Pulse→QuinticOut; non-Legacy side → `{...(includeAdvanced ? current motion_options : {}), physics: side==="physics", adaptive: side==="adaptive", flick_momentum: includeAdvanced && current.flick_momentum && (physics||adaptive)}`. In profile editor, the unsaved profile is merged over global (`Ti`); **note** `Ti` replaces a missing profile `motion_options` with `{}` (drops global V3 options for profile preview/A-B).
- Playback: requestAnimationFrame at 120 fps logical frames; reduced-motion (`respect_reduce_motion`: Always or Auto+OS) jumps straight to final positions; changing settings/side/scenario/checkbox resets results; unmount cancels.

#### 3.4.5 Physics/Adaptive preview (`ef`/`Ju`/`Qu`, `S:6571-6694`)

- Shown inside the Animation card only when `motion_options.physics || motion_options.adaptive`; collapsible `<details>` summary `settings.easing_curve.preview` **Preview**; when open, a 240px-tall scrollable "Lorem ipsum" pane (60 paragraphs) driven by a live `SmoothEngine` from current settings (`Xu`), wheel events mapped `delta = round(-deltaY/100*120)` and `on_wheel(delta, now)`; in the profile editor, `profile` state is merged over global. Also reachable in profile editor (`P:324-325`). Not required for personal-use acceptance beyond visual parity.

#### 3.4.6 Physics/Adaptive preview? Presets for V3?

There are **no V3 presets**. The "presets" adjacent to V3 are: the 9 scroll-feel presets (Scroll tab / profile editor; only 4 fields, not V3-aware), the mode selector (legacy/pulse/physics/adaptive), the "Use legacy motion" reset, and the A/B scenario presets (`single/rolling/reversal/flick`). The landing docs' "Pulse/Physics/Adaptive" text in CHANGELOG 1.38 is the only description of V3 presets; no preset buttons exist.

### 3.5 Devices tab

Order: **Precision touchpad** card → **Per-device profiles** card → **Monitor profiles** card (`S:8800-8810`).

#### 3.5.1 Precision touchpad (`TP:1-134`)

| Control | i18n / en / zh | Behavior |
|---|---|---|
| Card title | `section.touchpad` Precision touchpad / 精密触控板 | — |
| Detected row | `settings.touchpad.detected` Detected / 已检测; `settings.touchpad.source.Wheel` Mouse wheel / 鼠标滚轮; `.source.HighResWheel` High-resolution wheel / 高分辨率滚轮; `.source.Touchpad` Precision touchpad / 精密触控板 | Read-only: "Detected:" + emoji (`Wheel` 🖱️, `HighResWheel` 🖱️⚡, `Touchpad` 💻) + label. Source from `get_input_source()` and `input-source-changed` event; defaults `"Wheel"` until fetched |
| Smooth touchpad scrolling (`touchpad-enable`) | `settings.touchpad.enable.title` Smooth touchpad scrolling / 平滑触控板滚动; `.desc` Turn off to use the application's native touchpad behavior. / 关闭后将使用应用自带的触摸板行为。 | switch `touchpad_smoothing_enabled`; default unclear (docs On; core/live off); patch → debounced save; when off both sliders disabled |
| Pixel multiplier (`touchpad-mult`) | `settings.touchpad.pixel_multiplier.title` Pixel multiplier / 像素倍率; `.desc` Scale raw pixel deltas from the touchpad / 缩放触控板的原始像素增量 | slider 0.5–3 step 0.1; `touchpad_pixel_multiplier`; fallback 1.0; trailing `x.xx` + `x`; reset button compares against backend defaults; disabled when smoothing off |
| Acceleration factor (`touchpad-accel`) | `settings.touchpad.acceleration.title` Acceleration factor / 加速系数; `.desc` Boost large flicks. 0 disables acceleration. / 增强快速滑动。0 表示禁用加速。 | slider 0–3 step 0.1; `touchpad_acceleration_factor`; fallback 1.0; trailing `x.xx` + `x`; disabled when smoothing off. **Native 2.0.0:** control removed; persisted field only. |

#### 3.5.2 Per-device profiles (`D:1-529`)

- Card title `section.device_profiles` **Per-device profiles** / **设备配置文件**; description `device_profiles.description` **Customize smoothing or bypass per physical mouse (matched by VID:PID).** / **按物理鼠标 (VID:PID) 自定义平滑滚动或直通。**; Refresh button `device_profiles.refresh` **Refresh devices** / **刷新设备** (spinner while loading; calls `list_input_devices()`).
- States: `device_profiles.loading` **Scanning input devices…** / **正在扫描输入设备…**; `device_profiles.load_error` **Could not load input devices.** / **无法加载输入设备。** (with refresh); `device_profiles.empty` **No scroll-capable mice detected yet. Plug in a mouse and refresh.** / **尚未检测到带滚轮的鼠标。**
- Rows: connected devices from `list_input_devices()` merged by `id.trim().toLowerCase()` with stored `device_profiles[].device_key.trim().toLowerCase()`; stored-only entries show `device_profiles.disconnected` **Disconnected** / **已断开**; name = `device.name || device_key`; transport badge if present. Each row:
  - Mode select `aria-label` `device_profiles.mode_aria` **Smoothing mode for {{name}}** / **{{name}} 的模式**; values: `default` → `device_profiles.mode_default` **Global default** / **全局默认**; `enabled` → `mode_enabled` **Force enabled** / **强制启用**; `disabled` → `mode_disabled` **Bypass (raw)** / **直通 (原始)**; maps to `enabled: null|true|false`.
  - Remove button `device_profiles.remove_aria` **Remove device override for {{name}}** / **移除 {{name}} 的设备覆盖**; toast `device_profiles.removed` **Removed device override for {{name}}** / **已移除 {{name}} 的设备覆盖设置**.
  - When mode != disabled: **Speed multiplier** (`device_profiles.speed_mult` / 速度倍率), slider 0.2–4 step 0.1, value `speed_multiplier ?? 1`; shows `device_profiles.inherit` **Inherit global** / **继承全局** when null; reset icon when non-null (`reset_speed_aria`, tooltip `device_profiles.reset_field` **Reset to global default** / **重置为全局默认**); values within ±0.01 of 1 are stored as `null`; `aria` `speed_mult_aria` **Speed multiplier for {{name}}**.
  - **Step size** (`device_profiles.step_size` / 步长), slider 10–500 step 5, value `step_size_px ?? settings.step_size_px ?? 144`; shows inherit when null; reset icon (`reset_step_aria`); `aria` `step_size_aria` **Step size for {{name}}**.
  - **Reverse direction** (`device_profiles.reverse_dir` / 反转方向) select: inherit → `device_profiles.inherit`; inverted → `reverse_on` **Inverted** / **已反转**; normal → `reverse_off` **Normal** / **正常**; writes `reverse_wheel_direction: null | true | false`.
- Unexposed schema fields (still persist when present): `animation_time_ms`, `horizontal_smoothness`, `high_res_threshold`, `high_res_soft_knee_boost`, `high_res_grab_grace_ms`.

#### 3.5.3 Monitor profiles (`MP:1-125`; also rendered in Apps tab)

- Card title `section.monitor_profiles` **Monitor profiles** / **监视器配置**; description `monitor_profiles.description` **Assign a scroll profile to each monitor. When you move to a different monitor, SmoothScroll switches automatically.** / **为特定监视器分配滚动配置文件。应用配置文件始终优先。** (zh adds "app profiles always take priority" — see precedence §5.1). Hidden entirely when `list_monitors()` returns empty/fails.
- One row per monitor: display `friendly_name || device_name` + dimensions `${right-left}×${bottom-top}` (`rect`); select `aria-label` `monitor_profiles.select_profile_aria` **Scroll profile for {{name}}** / **{{name}} 的滚动配置**; options: `__global__` → `monitor_profiles.global_default` **Global default** / **默认（全局）**, plus each profile name. Selecting a profile upserts `{device_name, friendly_name, profile_id}`; selecting Global removes the entry (`MP:66-82`).

### 3.6 Apps tab

Wide 2-column layout (`lg:grid-cols-12`): left (7 cols) **Per-app assignments**; right (5 cols) **Scroll profiles** then **Monitor profiles**. (Desktop only; mobile stacks.)

#### 3.6.1 Per-app assignments (`yf`, `S:7608-7810`; dialog `xf`, `S:7316-7607`)

- Card title `section.app_profiles` **Per-app assignments** / **应用对应配置** (i18n `section.app_profiles`); description `app_profiles.description` **Choose how SmoothScroll behaves in specific apps. A binding on one monitor overrides the app's binding; the app's binding overrides the monitor's; the monitor's overrides the global default.** / **选择 SmoothScroll 在特定应用中的行为方式。单个显示器上的绑定优先于应用绑定；应用绑定优先于显示器绑定；显示器绑定优先于全局默认设置。**
- "Assign app" button `app_profiles.assign` **Assign app** / **分配应用** (lucide icon) opens dialog.
- List merges: `app_profiles` entries (process name, profile id, no monitor) + `app_monitor_profiles` entries (display `${process_name} · ${friendly_name || device_name}`, monitor badge chip `friendly_name`; profile id). Empty state `app_profiles.empty` **No per-app overrides. All apps use your global settings.** / **尚无应用覆盖。所有应用都使用全局设置。**
- Row: name; profile select (`aria-label` `app_profiles.select_profile_aria` **Scroll profile for {{name}}** / **{{name}} 的滚动配置**) with options `__disabled__` → `app_profiles.disabled` **Disabled (pass-through)** / **禁用（直接传递）**, plus each profile name (unknown id shown as `app_profiles.unknown_profile` **Unknown profile** / **未知配置**); changing → `assignAppProfile(processName, profileId, monitor|null)` + toast `app_profiles.assigned` **{{name}} → {{profile}}** / **{{name}} → {{profile}}** (`profile` = disabled label or profile name; monitor rows name = `${process} · ${friendlyName}`; non-monitor toast name = process name); failure toast `errors.app_profile_assign_failed`.
- V2H button: only on non-monitor rows whose profile != disabled; icon button `aria-pressed`, `aria-label` `app_profiles.vertical_to_horizontal_aria` **Convert vertical scroll to horizontal for {{name}}** / **为 {{name}} 将垂直滚动转为水平滚动**, `title` `app_profiles.vertical_to_horizontal_title` **Vertical to horizontal** / **垂直转水平滚动**; toggles canonical process in `vertical_to_horizontal_apps` (via `patch`, debounced save); active style `secondary`.
- Remove button `app_profiles.remove_aria` **Remove override for {{name}}** / **移除 {{name}} 的覆盖** → `unassignAppProfile(processName, monitor?.deviceName ?? null)`; toast `app_profiles.removed` **Removed override for {{name}}** / **已移除 {{name}} 的覆盖**; failure `errors.app_profile_remove_failed`.
- **Assign dialog** (`app_profiles.dialog.*`):
  - Title `app_profiles.dialog.title` **Assign profile to app** / **为应用分配配置**; desc `app_profiles.dialog.desc` **Pick the profile to use, then choose which app to assign it to.** / **选择要使用的配置，然后选择要分配的应用。**
  - Profile select (`assign-profile-select`), label `app_profiles.dialog.select_profile` **Profile to assign** / **要分配的配置**; options: `__disabled__` (see above) + profiles; default first profile if any else `__disabled__`.
  - Monitor select (`assign-monitor-select`) shown only when >1 monitors are known (`list_monitors()` cached). Label `app_profiles.dialog.select_monitor` **Monitor** / **显示器**; options: `__all__` → `app_profiles.dialog.all_monitors` **All monitors** / **所有显示器** + each monitor rendered `friendly_name (WxH)`. Selecting a specific monitor scopes the binding; `__all__` → app-level.
  - Running-process list from `list_running_processes()`: rows show icon? (name + window_title; virtualized 44px rows, 240px height), filter input `placeholder`/`aria-label` = `excluded.dialog.filter` **Filter…** / **筛选…**; while scanning `excluded.dialog.scanning` **Scanning processes…** / **正在扫描进程…**; no match `excluded.dialog.no_match` **No matching processes.** / **没有匹配的进程。**; already-assigned names are filtered out.
  - Manual entry input: `excluded.dialog.manual` **Or type process name…** / **或输入进程名…** (Windows) or `app_profiles.dialog.manual_unix` **Or type process name (e.g. firefox)…** / **或输入进程名（例如 firefox）…** (Linux/macOS); Enter or button `excluded.dialog.manual_button` **Add** / **添加** commits trimmed name. Cancel `excluded.dialog.cancel` **Cancel** / **取消**.
  - **Suggestion card** (when typed/selected name yields `suggestProfileForApp` with `category !== "Unknown"`): blue info box; `profiles.suggest.title` **Suggested for {{category}}** / **为 {{category}} 推荐** + `: ` + either `profiles.suggest.disable` **Disable smoothing** / **禁用平滑滚动** (when `preset.kind === "Disabled"`) or `profiles.suggest.custom_preset` **Custom preset ({{step}}px, {{ms}}ms)** / **自定义预设（{{step}}px，{{ms}}ms）**; buttons `profiles.suggest.use` **Use suggestion** / **使用建议** and `profiles.suggest.pick_manually` **Pick manually** / **手动选择**.
    - Use: if preset.kind === "Disabled" → `assignAppProfile(app, "__disabled__", monitor)`; else `createProfile("${category_label} (auto)")` → `updateProfile({...created, ...preset.data, id: created.id, name})` → `assignAppProfile(app, newId, monitor)`; closes dialog.

#### 3.6.2 Scroll profiles (`P:1-821`)

- Card title `section.profiles` **Scroll profiles** / **滚动配置**; description `profiles.description` **Custom scroll settings you can assign to specific apps.** / **可指定给特定应用的自定义滚动配置。**
- Header button `profiles.create` (lucide plus) **Create profile** / **创建配置** → inline create dialog: title `profiles.create_dialog.title` **Create profile** / **创建配置**; desc `profiles.create_dialog.desc` **Give your new profile a name. You can edit its settings next.** / **为新配置命名，下一步可编辑其设置。**; placeholder `profiles.create_dialog.placeholder` **e.g. Fast, Mac-like, Slow Reading** / **例如：快速、Mac 风格、慢速阅读**; buttons `common.cancel` Cancel / 取消 and `profiles.create` Create profile / 创建配置. `create_profile({name})`; toast on success `profiles.created` **Profile "{{name}}" created** / **已创建配置 "{{name}}"**; error `errors.profile_create_failed`; empty name → inline `profiles.name_required` **Profile name is required** / **配置名称不能为空**. On success opens the editor for the new profile.
- Empty state `profiles.empty` **No custom profiles yet. Create one to fine-tune scroll behavior per app.** / **尚无自定义配置。创建一个配置来按应用微调滚动行为。**
- Row: name; assignment badge `profiles.assigned_to` **Assigned to {{count}} app** / **已分配给 {{count}} 个应用** or `_plural` **Assigned to {{count}} apps** / **已分配给 {{count}} 个应用**, or `profiles.unassigned` **Not assigned to any app** / **尚未分配给任何应用**. Edit icon (`aria-label` `profiles.edit_aria` **Edit {{name}}**) opens Profile Editor; delete icon (`profiles.delete_aria` **Delete {{name}}**) opens confirm dialog.
- Delete: blocked when in use → toast `errors.profile_in_use` / `profile_in_use_plural`; confirm dialog title `profiles.delete_confirm` **Delete profile "{{name}}"?** / **删除配置 "{{name}}"？**; body `profiles.delete_confirm_desc` **This profile will be removed permanently. Apps assigned to it must be unassigned first.** / **此配置将被永久删除。请先取消分配给该配置的应用。**; buttons Cancel / `profiles.delete` **Delete** / **删除**; success toast `profiles.deleted`; failure `errors.profile_delete_failed`.
- **Profile editor** modal (large, scrollable body):
  - Header title `profiles.edit_title` **Edit profile: {{name}}** / **编辑配置：{{name}}**; actions: **Apply preset…** (`profiles.apply_preset` / 应用预设, popover listing all 9 presets by `presets.<id>`; selecting opens confirm — title `profiles.apply_preset_confirm_title` **Replace current settings?** / **替换当前设置？**, body `profiles.apply_preset_confirm_body` **This will overwrite step size, animation time, max velocity, and acceleration max.** / **这将覆盖步长、动画时长、最大速度和最大加速度。**, confirm `profiles.apply_preset_confirm` **Replace** / **替换**, cancel); Save button; close X.
  - Fields in order (all with descriptions from `settings.*`): Profile name (`profiles.field.name` **Profile name** / **配置名称**, desc `profiles.field.name_desc` **A friendly label shown in the app list** / **在应用列表中显示的友好标签**); Step size; Animation time; Max velocity; Max acceleration; Tail to head ratio; [if global safety mode on: status `motion_v3.suspend_active`]; **Engine V3 panel** (`profile-motion-v3`; same `rf` labels/behavior; disabled iff profile `wheel_output_mode !== "SmoothPulses"`; no pacing toggle; reset button does not clear pacing); A/B compare (`ne`, Windows only); physics/adaptive Preview (`ae`); Smooth easing; Easing curve; Reverse direction; Smooth horizontal wheel; Convert Shift + Wheel to horizontal; Wheel compatibility; Smooth zoom; Invert zoom direction; Zoom sensitivity (`settings.zoom_sensitivity.title` **Zoom sensitivity** / **缩放灵敏度**, desc **Scale Ctrl+Wheel zoom speed** / **调整 Ctrl+滚轮的缩放速度**, slider 0.25–4 step 0.25, trailing `x.xx`+`x`); Vertical to horizontal (`app_profiles.vertical_to_horizontal_title/desc`); Coast brake; Max output speed cap; High-res soft-knee boost; High-res stop grace.
  - Save: validates non-empty name → `profiles.name_required`; calls `updateProfile({...draft, name})` → toast `profiles.saved` **Profile "{{name}}" saved** / **已保存配置 "{{name}}"**; failure `errors.profile_update_failed`; closes. Auto profile suggestions are created on demand as above.
  - Note: changing base fields does not auto-clear preset state; profile editor preset popover is the only bulk apply.

#### 3.6.3 Monitor profiles

Same card as §3.5.3; rendered on the Apps tab right column (under Scroll profiles) and on Devices tab.

### 3.7 Game mode tab (`GM:1-346`)

| Element | i18n / en / zh | Behavior |
|---|---|---|
| Card title | `section.game_mode` Game mode / 游戏模式 | — |
| Auto-disable switch | `game_mode.auto_disable` Auto-disable in games / 游戏中自动禁用 | switch `id=game-mode-auto-disable`; `game_mode_enabled`; default true, live true; on change `patch` (debounced save); no backend command, relies on `save_settings` |
| Status row | `game_mode.status_label` Status / 状态; active: `game_mode.status_active` **🎮 Active — smooth scrolling paused** / **🎮 已启用 — 已暂停平滑滚动**; inactive: `game_mode.status_inactive` **Inactive** / **未启用** | amber row + dot when active; drives from `get_game_mode_status()` (bool) and `game-mode-changed` event payload (bool); initial false; fired by backend when a known game is foreground / state changes |
| Known games | `game_mode.known_games` Known games / 已知游戏 | One chip per `game_mode_known_apps` entry in stored order: 16px icon (28 bundled PNGs by exe basename; custom games fetch `get_known_game_icons({names})` in 24-item chunks → base64 `data:image/png;base64,…`; fallback gamepad icon) + exact stored name + remove `×` (`aria-label` `layout.remove_game_aria` **Remove {{name}}** / **移除 {{name}}**). Remove → `removeKnownGame(name)` then patch list; failure toast `errors.game_mode_remove_failed`. No reset/confirm. |
| Search/add | input `id=game-mode-search`; placeholder `game_mode.search_placeholder` **Search games or type a .exe name…** / **搜索游戏或输入 .exe 名称…** (Windows) or `game_mode.search_placeholder_unix` **Search games or type a process name…** / **搜索游戏或输入进程名…**; empty state `game_mode.empty_state` **No match? Type the .exe name and press Enter.** / **没有找到？输入 .exe 名称后按 Enter。** (Windows) or `game_mode.empty_state_unix` **No match? Type the process name and press Enter.** / **未找到？请输入进程名并按 Enter。**; loading `game_mode.loading` **Scanning apps…** / **正在扫描应用…** | Combobox: focus opens; `get_game_catalog()` → `[{exe_name, display_name?}]` minus already-known; filter by exe_name/display_name; Enter adds typed text (trimmed, case-insensitive duplicate check) via `addKnownGame(name)` + patch `[...known, name]`; failure `errors.game_mode_add_failed`. Picking a catalog item passes its `exe_name`. Uses `list_running_processes` too? (GameMode merges catalog + running windows; `X`/`V` flags). Escape/outside closes. |

### 3.8 Behavior tab (`BehaviorSection`; `BH:1-296`)

Card title `section.behavior` **Behavior** / **行为**. Rows in order (Windows):

| Order | Control (id) | Title i18n / en / zh | Description i18n / en / zh | Setting / action |
|---|---|---|---|---|
| 1 | Force Smooth on All Apps (`force-enable-all-apps`) — **Windows only** | `settings.force_enable_all.title` Force Smooth on All Apps / 强制为所有应用启用平滑 | `settings.force_enable_all.desc` Override auto-disable for Windows native apps / 覆盖 Windows 原生应用的自动禁用（记事本、Edge 等） | switch `force_enable_all_apps`; default false [docs/core], live true; patch → debounced save |
| 2 | Auto-disable in Windows apps (`auto-disable-windows-apps`) — **Windows only** | `settings.auto_disable_windows_apps.title` Auto-disable in Windows apps / 在 Windows 应用中自动禁用 | `settings.auto_disable_windows_apps.desc` Pause smooth scrolling in built-in Windows apps that already have native smooth scrolling. SmoothScroll will resume automatically when you switch away. / 在已具备原生平滑滚动的 Windows 内置应用中暂停平滑滚动。切换到其他应用时 SmoothScroll 会自动恢复。 | switch `auto_disable_windows_apps`; default/live true; patch → debounced save; turning OFF triggers cleanup of auto-disabled app bindings (§2.2) |
| 3 | Global hotkey (`hotkey-toggle`) | `settings.global_hotkey.title` Global hotkey / 全局快捷键 | `settings.global_hotkey.desc` Press the chosen combination anywhere to toggle smooth scrolling / 在任何位置按下所选组合键以切换平滑滚动 | switch `enable_global_hotkey`; default/live true; `patchLocal` then `set_hotkey_enabled({enabled})`; failure → toast `errors.hotkey_toggle_failed` + revert |
| 4 | Hotkey combination (`hotkey-accel`) | `settings.hotkey_accelerator.title` Hotkey combination / 快捷键组合 | `settings.hotkey_accelerator.desc` Click and press the keys you want to use / 点击并按下您想使用的按键 | recorder box (`role=button`, `aria-label` `settings.hotkey_accelerator.aria` **Hotkey combination input** / **快捷键组合输入框**; idle text `settings.hotkey_accelerator.empty` **Click to record** / **点击以录制**; recording `settings.hotkey_accelerator.press` **Press a key combination…** / **请按下组合键…**); disabled when hotkey toggle off. Accepts modifiers Ctrl/Alt/Shift/Win + key A–Z/Digit 0–9/F1–F24 (at least one modifier); Escape cancels; keyup commits. Display maps Win→Win/Cmd/Super per OS. On commit `patchLocal` + `set_hotkey_accelerator({accelerator})`; success toast `settings.hotkey_accelerator.saved` **Hotkey saved** / **已保存快捷键**; failure toast `errors.hotkey_save_failed` + revert |
| 5 | Start with Windows (`autostart`) | Windows: `settings.start_with_os.title` Start with Windows / 随 Windows 启动; macOS: `tray.start_with_macos` Start at Login / 登录时启动; Linux: `tray.start_with_system` Start with system / 开机启动 | `settings.start_with_os.desc` Launch SmoothScroll on login / 登录时自动启动 SmoothScroll | switch `start_with_os`; default false, live true; `patchLocal` + `set_autostart({enabled})`; failure toast `errors.autostart_failed` + revert |
| 6 | Start minimized to tray (`start-minimized`) | `settings.start_minimized.title` Start minimized to tray / 启动时最小化到托盘 | `settings.start_minimized.desc` Hide the settings window on launch / 启动时隐藏设置窗口 | switch `start_minimized`; default/live true; patch → debounced save (no command) |
| 7 | Respect system Reduce Motion (`reduce-motion`) | `settings.reduce_motion.title` Respect system Reduce Motion / 尊重系统的减少动画设置 | `settings.reduce_motion.desc` When the system requests reduced motion, scroll becomes instant instead of smooth / 当系统请求减少动画时,滚动将变为即时而非平滑 | select `respect_reduce_motion`; options `Auto` → `settings.reduce_motion.auto` **Auto (follow system)** / **自动(跟随系统)**; `Always` → `always` **Always instant** / **始终即时**; `Never` → `never` **Always smooth** / **始终平滑**; default Auto, live Auto; `undefined` fallback Auto |
| 8 | Reduce-motion status line | `settings.reduce_motion.status_on` **OS Reduce Motion: ON** / **系统减少动画:开**; `status_off` **OS Reduce Motion: OFF** / **系统减少动画:关** | — | text row; value from `get_reduce_motion_status()` + `reduce-motion-changed` event bool |

Note: row order above includes rows only on Windows for 1–2; on macOS/Linux those two are omitted. The section is only rendered on the Behavior tab.

### 3.9 About tab

Wide 2-col: left **About card** (`Ab`), right **Support this project** card + **Backup & restore** card (`B`).

**About card rows:**
- Version: `about.version` **Version** / **版本**; value = `app_version` (may briefly be blank).
- Author: `about.author` **Author** / **作者**; link text **Nguyễn Quang Trường** → `https://github.com/quangtruong2003` via external open.
- Homepage: `about.homepage` **Homepage** / **主页**; link text `github.com/…` → `about.homepage_url` (`https://github.com/quangtruong2003/SmoothScroll`).
- Updates: `about.updates` **Updates** / **更新**; action `about.check_now` **Check now** / **立即检查** / while checking `about.checking` **Checking…** / **正在检查…**; states: `about.up_to_date` **You are running the latest version.** / **您正在使用最新版本。**; `about.update_available` **Update available: v{{version}}** / **有可用更新: v{{version}}** + `about.install_now` **Install now** / **立即安装** (or `about.downloading` **Downloading… {{pct}}%** / **正在下载… {{pct}}%**); after install `about.ready_to_restart` **Update installed. Restart to apply.** / **已安装更新。重新启动以应用。** + `about.restart_now` **Restart now** / **立即重启**; errors `about.update_check_failed` / `about.update_install_failed` (toast + inline). Uses Tauri updater plugin (`plugin:updater|check`, `download_and_install`, `plugin:process|restart`) — not in `Ke`.
- Action rows: `about.show_release_notes` **Show release notes** / **查看发行说明** (fires `whatsnew:open` window event); `about.open_logs` **Open log folder** / **打开日志文件夹** (`open_log_dir`, failure toast `errors.open_logs_failed`); `about.rerun_setup` **Re-run setup wizard** / **重新运行设置向导** (`reset_onboarding` then store reload).

**Support card** (`wf`, `S:7811-7899`): title `support.title` **Support this project** / **支持这个项目**; two buttons: yellow **Buy me a coffee** (`support.buy_me_a_coffee`; opens `https://buymeacoffee.com/smoothscroll`; if external open fails, falls back to QR dialog showing local `bmc-qr` asset) and **Vietnam bank** (`support.bank_vietnam` / 越南银行; opens QR dialog). QR dialog uses `support.qr_zoom_title` **Scan to transfer** / **扫码转账**, `support.qr_alt` **VietQR for bank transfer** / **用于银行转账的 VietQR**, `support.qr_load_failed` **Could not load QR** / **无法加载二维码**; constants: bank code `970454`, account `0947890450`, holder `NGUYEN QUANG TRUONG`, VietQR image URL. Legacy copy keys (`support.description`, `or_bank_transfer`, `bank_account`, `bank_name`, `copy_account`, `copied_toast`, `copy_failed`, `donate_button`) are unused in v1.41.

**Backup & restore card:** labels/behavior in §4.5.

### 3.10 Keyboard shortcuts sheet (`jf`, `S:8107-8186`)

- Opens on `?` or `Ctrl+/` (Cmd+/ macOS) anywhere in the Settings window except inputs/textareas/contentEditable; closes on Esc; modal `max-w-[480px]`. Title `cheatsheet.title` **Keyboard shortcuts** / **键盘快捷键**.
- Rows (hardcoded keys + labels):
  - `?` → `cheatsheet.toggle` **Show / hide this sheet** / **显示 / 隐藏此面板**
  - `Ctrl` + `/` (or `⌘` + `/` on Mac) → `cheatsheet.toggle_alt` **Same — alternative** / **同上 — 替代键**
  - `Ctrl Alt S` → `cheatsheet.toggle_smoothing` **Toggle smooth scrolling on/off** / **切换平滑滚动开关** (hardcoded; does **not** reflect a custom hotkey accelerator — limitation)
  - `Esc` → `cheatsheet.close` **Close dialogs / this sheet** / **关闭对话框 / 此面板**
  - `Tab` → `cheatsheet.tab` **Move focus between controls** / **在控件之间切换焦点**
  - `Space` → `cheatsheet.space_slider` **Toggle slider value (when focused)** / **切换滑杆值（聚焦时）**
  - `←` `→` → `cheatsheet.arrows` **Adjust slider step-by-step** / **逐步调整滑杆**
  - Footer `cheatsheet.hint` **Press ? anywhere to open this sheet** / **在任意位置按 ? 打开此面板**

### 3.11 i18n coverage and exact zh behavior

- 603 flat keys; 14 locales (`en, vi, zh, fr, de, hi, id, it, ja, ko, pt-BR, es, tr, ru`). `en` is loaded always as fallback; selected locale lazily loaded; runtime switch: load bundle → store `patchLocal` → `change_language` (revert on failure).
- **zh is incomplete in v1.41:** 72 keys equal English in `app-zh.json`. Breakdown: `motion_v3` **48/50 untranslated** (only `motion_v3.description_cross_platform` is translated; `motion_v3.reversal_desc` has an older, shorter Chinese text; every mode/demo/worker/safety/A-B label renders English); `settings.quick_scroll_modifier.*` 4 keys (`ctrl/alt/shift/ctrl_alt` intentionally language-neutral); `language.*` 14 native names; `about.homepage_url`, `app.title`, `error_boundary.email_subject`, `forced_update.unknown_version`, `app_profiles.assigned` (`{{name}} → {{profile}}`), plus a few proper nouns.
- Because the live user config is `language:"zh"`, the **Engine V3 area currently renders almost entirely in English** (except physics/adaptive description keys under `settings.easing_curve.*` and `Flick*`, which are translated). Rewrite decision: either translate `motion_v3.*` fully into zh (recommended UX) or replicate English fallback; acceptance tests should assert whichever is chosen. Do not treat zh `motion_v3.reversal_desc` as authoritative (it lacks "Always on in Physics and Adaptive").
- Locale-sensitive formatting: `month/day` not used in Settings; `about.downloading`/`forced_update.downloading` use `{{pct}}`; version strings prefixed `v`; trailing units are hardcoded (`px`, `ms`, `x`, `Hz`, `%`). Chinese descriptions contain half-width commas in some strings (`当系统请求减少动画时,滚动将变为即时而非平滑`) — preserve exact text if byte-parity matters.
- `?section=` / `navigate-to` mapping bug (§3.1): only `"excluded-apps"` → `"apps"`. Tray "Open Settings" does not target a tab. The rewrite can improve this; if keeping frontend code unchanged, keep `excluded-apps` alias.

---

## 4. Tray, hotkey/autostart, onboarding, What's New, backup, stats

### 4.1 Tray icon — click map and lifecycle

**The click handler is backend-only** (no click handler in the JS bundle; the panel is a separate Tauri window labelled `tray-panel`). Documented behavior (`docs.shortcuts`, landing tray docs, CH 1.1.0/0.1.0/1.13/1.38):

| Gesture / action | Behavior | Evidence / confidence |
|---|---|---|
| **Single left-click** tray icon | Toggle smooth scrolling ON/OFF globally (same state as `enabled`; emits `enabled-changed`; avoids opening anything) | `docs.shortcuts`; landing tray docs; CH 0.1.0 "Tray icon with Enable toggle"; high confidence for docs, handler backend-side |
| **Double left-click** tray icon | Open/focus the main Settings window (`show_main_window`) | `docs.shortcuts`; CH 1.1.0 "open main settings on double-left-click". Backend must debounce single-click vs double-click (not specified in frontend; must not toggle twice on a double-click) |
| **Right-click** tray icon | Open/toggle the compact floating tray panel window labelled `tray-panel`, anchored above the taskbar near the tray | `docs.shortcuts`; landing "Right-click the tray icon"; CH 1.0 "Tray panel + main window UX", 1.15 auto-fit width, 1.28.3 "measure tray panel content before first reveal". Panel does **not** run accessibility/update checks. Backend owns hide-on-blur / outside click / right-click toggle / positioning |
| Tray icon appearance | Reflects live enabled state (active/paused) when `show_tray_icon_state:true` (persisted default/live true; **no UI/i18n**; only referenced by store selector) | landing "Tray icon updates live to show active or paused state"; backend-only |
| Close main window (X) | Hides to tray instead of quitting; process keeps running | CH 0.1.0; landing "stays out of your taskbar" |
| Quit | Only via tray panel **Quit SmoothScroll** or forced-update **Quit app** → `quit_app`; exits directly (CH 1.38 "Exit directly when selecting Quit from the system tray") | `T:596-598`, `FU:22-24` |
| Single instance | Only one tray icon / one process (second launch focuses/shows existing window or exits) | CH 1.2.1 "prevent multiple tray icons via single-instance"; backend-only |
| Always-on-top | **No evidence** for tray panel or main window; panel is described as "anchored above your taskbar". Do not claim as requirement; verify on Windows before setting topmost flags | ambiguity |
| Tray tooltip / menu | No tooltip text or native menu in frontend; panel is custom HTML. `open_tray_panel` and `navigate_to` commands are unused wrappers | `I:12993-12996`; middleware |

**Tray panel data flow:** on mount `load()` settings if not hydrated; `get_enabled()` boot state + `enabled-changed` listener; `settings-changed` → `setAll(payload)`; `get_foreground_app_context()` immediately and every **2000 ms** only while `document.visibilityState === "visible"`; polling stops on blur/hidden, restarts on focus/visibility; `settings-changed` triggers a foreground refresh while polling; context equality compares `process_name, suggested_category, suggested_category_label, current_profile_id, is_excluded, app_icon_base64`.

### 4.2 Tray panel layout and behavior (`T:1-662`)

Root `.tray-panel-root.tray-panel-flex`, theme applied from `settings.theme`. Auto-fits physical window size: `ResizeObserver` + initial measure → `resize_tray_panel({width: round(cssW * devicePixelRatio), height: round(cssH * devicePixelRatio)})`, skipping heights `< 50` and unchanged rounded sizes; errors swallowed (DPI-aware). `TrayPanel` is a separate window; **no** Esc/close button; backend hides it on blur/outside/right-click.

Top → bottom:

| # | Region | Exact labels (i18n key, en / zh) | Behavior |
|---|---|---|---|
| 1 | Header | "SmoothScroll" (hardcoded brand), status dot (green on / muted off) + `tray.status_on` **ON** / **开** or `tray.status_off` **OFF** / **关** | Read-only; reflects enabled state from `get_enabled` + `enabled-changed` |
| 2 | Announcement banner (conditional) | `announcement.open_link` **View details** / **查看详情**; `announcement.dismiss` **Dismiss announcement** / **关闭公告** (aria-label) | Rendered via `<AnnouncementBanner variant="tray" onOpenSettings={openSettings}>` when backend announcement exists and is not dismissed; title/body from backend; compact (`max-w-[260px]`, body clamped 3 lines); dismiss X; **"View details" opens Settings** (`show_main_window` + `close_tray_panel`) rather than the URL in tray variant |
| 3 | Current app row | `tray.current_app.toggle_failed` **Could not update smoothing for this app.** / **无法更新此应用的平滑滚动状态。** | Only when foreground `process_name` exists: app icon (`app_icon_base64` / fallback), friendly process name (derived: strip `.exe`, split on `-_\s`, title-case; or backend display?), category?; switch to disable/enable for this app. Toggle: ON → `unassign_app_profile(process)`; OFF → `assign_app_profile(process, "__disabled__", null, null)`; then refresh context; failure → inline error for 3.5 s. Row's own switch state = `is_excluded` (disabled) vs smoothing on. |
| 3a | Profile pill + popover | `tray.profile_label` **Profile** / **配置**; `tray.profile_default` **Default (global)** / **默认（全局）**; `tray.profile_disable` **Disable for this app** / **为此应用禁用**; `tray.profile_disabled` **Disabled** / **已禁用** | Pill rendered only when foreground app exists **and** `profiles.length > 0`; shows `Profile: <name>` or `Disabled`; click opens popover (listbox, `aria-label=Profile`, Esc closes, outside mousedown closes, fixed-position anchored to pill, max height). Options: Default (global) → `unassign_app_profile(process, null)`; Disable for this app → `assign_app_profile(process, "__disabled__", null, null)`; divider; each profile by name → `assignAppProfile(process, id, null, null)`. Current selection: `app_profiles[canonical] ?? current_profile_id ?? undefined`; `is_excluded` → "Disabled". Selecting current value closes without write. Backend `settings-changed` refreshes store, and refresh calls `get_foreground_app_context` |
| 4 | Master switch row | `tray.smooth_scrolling` **Smooth Scrolling** / **平滑滚动** | Switch with pointer icon; checked = header enabled; optimistic local state + `set_enabled({enabled})`; revert on failure |
| 5 | Divider | — | — |
| 6 | Open Settings | `tray.open_settings` **Open Settings** / **打开设置** | Calls `show_main_window` then `close_tray_panel` (awaits close then show); opens main window at default tab (no navigate-to) |
| 7 | Quit | `tray.quit` **Quit SmoothScroll** / **退出 SmoothScroll** | Destructive button → `quit_app` |

**Not present (legacy keys only):** version/engine info, start-with-Windows, start minimized, Excluded Apps, Open Log, Manage profiles, tooltip, close button. `tray.quick_access`, `tray.actions`, `tray.excluded_apps`, `tray.open_log`, `tray.start_*`, `tray.profile_manage`, `tray.current_app.{heading,category,profile,default,disabled,disable_for_this_app,smoothing_on,smoothing_off}` are **unused** (removed in 1.13; some used by older panel). Tray variant profile-pill note: current selection falls back to `current_profile_id` (derived from monitor/global route) while "Default (global)" only removes the app-level entry — edge case where pill may show a monitor profile; acceptable to keep or clarify in rewrite.

### 4.3 Hotkey, autostart, start minimized, tray icon state

Covered control-by-control in §3.8 and field values in §2.2. Behavioral requirements:

- **Global hotkey** default `Ctrl+Alt+S`, enabled by default. Toggle anywhere (system-wide) flips `enabled` and broadcasts `enabled-changed` to Settings + tray. Recorder: click box → press modifiers (Ctrl/Alt/Shift/Win) + key (A–Z, 0–9, F1–F24), at least one modifier; Esc cancels; commits on keyup/final key; saves via `set_hotkey_accelerator({accelerator})`; backend registers globally and returns success/failure; on failure frontend reverts and toasts. `save_settings` may return `{hotkey_error}` (soft failure: settings saved, hotkey not registered) → toast `errors.save_ok_hotkey_failed` **Settings were saved, but the global hotkey could not be registered: {{error}}** / **设置已保存，但全局快捷键注册失败：{{error}}**; also relevant on backup import. `set_hotkey_enabled({enabled})` toggles registration; failure reverts. Hotkey registration must happen before/when settings load and after import/unlock; avoid reporting unsaved when only hotkey fails (CL 1.35.0).
- **Autostart (`start_with_os`)**: default false [docs/core], live true. Toggle writes `patchLocal` + `set_autostart({enabled})`; backend registers/unregisters OS login startup (Windows per-user Run key / Task Scheduler / shortcut; likely `tauri-plugin-autostart` or registry). Failure → revert + toast `errors.autostart_failed`. Current state read from `settings.start_with_os`, not `get_autostart` (wrapper unused). Toggle syncs across tray/Settings via settings store (tray panel does not show it in v1.41).
- **Start minimized (`start_minimized`)**: default true, live true; persistence-only field; on OS login/launch, if true hide main window and stay in tray; if false show Settings. No command; debounced save.
- **Tray icon state (`show_tray_icon_state`)**: default true, live true; backend-only; when true tray icon should visually distinguish active vs paused (tooltip/icon variants). No UI.
- **Launch/startup order:** parse window label → `tray-panel` renders panel only; main window checks accessibility → update check → if update available show main window + forced update; else Settings + onboarding/What's New/announcement. Single-instance enforcement and close-to-tray are backend.

### 4.4 Onboarding wizard (`O:1-324`)

**Entry gating** (`S:8685-8712`): wizard is considered only when `onboarding_completed_at == null` and settings loaded. If any of `step_size_px, animation_time_ms, max_velocity, acceleration_max` differs from Default `(144, 220, 20, 10)` → frontend silently calls `skip_onboarding()` (backend sets completion); wizard never opens. Only if all four equal Default does it open (forced modal: no X; Esc/outside-click disabled; Skip/Finish/Just-smooth close it). Consequence: **"Re-run setup wizard"** (`reset_onboarding` + reload) only shows the wizard if the four feel fields are currently exactly Default; otherwise it auto-completes again. This is a quirk; rewrite may either replicate or improve (recommended: `reset_onboarding` should always reopen the wizard). First-run can show What's New and onboarding stacked (both mounted; no z-order handling) — rewrite should sequence them (onboarding first, then What's New).

**Intro screen** (default):
- Sparkles icon; `onboarding_intro.title` **Welcome to SmoothScroll** / **欢迎使用 SmoothScroll**; `onboarding_intro.body` **We'll get your wheel feeling buttery smooth in under a minute. Pick a path below.** / **我们将在一分钟内让您的滚轮变得丝滑顺畅。请在下方选择一种方式。**
- Buttons:
  - `onboarding_intro.just_smooth` **Just smooth it (recommended)** / **直接平滑(推荐)** → `applyOnboardingPreset("General", "Balanced")`, reload store (backend sets completion), close.
  - `onboarding_intro.guided` **Tune it for me (3 quick steps)** / **为我调整(3 个快捷步骤)** → guided flow.
  - `onboarding_intro.skip` **Skip — I'll configure later** / **跳过 — 稍后设置** → `skip_onboarding()`, reload, close.

**Guided flow** (3-segment progress bar; header step title + Skip `onboarding.skip` **Skip** / **跳过**; footer Back `onboarding.back` **Back** / **返回** (disabled step 1), Next `onboarding.next` **Next** / **下一步** (disabled until choice), Finish `onboarding.finish` **Looks good — finish** / **看起来不错 — 完成**):

| Step | Title / subtitle | Choices (label en / zh — help en / zh) |
|---|---|---|
| 1 | `onboarding.step1.title` **What do you mostly do?** / **您主要做什么?**; `step1.subtitle` **We'll pick smart defaults for your work.** / **我们将为您的工作选择智能默认值。** | `onboarding.use_case.Reader` **Reader** / **阅读** — Articles, PDFs, long pages. / 文章、PDF、长页面。; `Coder` **Coder** / **编码** — VS Code, JetBrains, terminals. / VS Code、JetBrains、终端。; `Designer` **Designer** / **设计** — Photoshop, Figma, video editors. / Photoshop、Figma、视频编辑器。; `General` **General** / **通用** — A mix of everything. / 各种用途的混合。 |
| 2 | `onboarding.step2.title` **How should it feel?** / **您希望的手感如何?**; `step2.subtitle` **Pick a starting feel. You can fine-tune later.** / **选择一种起始手感。稍后可以微调。** | `onboarding.feel.Glide` **Glide** / **滑行** — Slow, mac-like, smooth. / 缓慢、Mac 风格、平滑。; `Balanced` **Balanced** / **平衡** — Recommended default. / 推荐的默认值。; `Snappy` **Snappy** / **迅捷** — Fast with little inertia. / 快速、惯性少。 |
| 3 | `onboarding.step3.title` **Try it out** / **试用一下**; `step3.subtitle` **Scroll the area below. If it feels right, finish.** / **滚动下方区域。如果感觉良好,请完成。** | Live scroll preview (WASM engine driven by computed preview settings; `Qu`/`Ju`, 240px pane with 60 lorem paragraphs); Back to step 2; Finish. |

**What onboarding applies** (backend `apply_onboarding_preset({useCase, feel})`; frontend preview logic `F` mirrors it):

1. Feel → preset: `Glide → mac_like`, `Balanced → default`, `Snappy → snappy`. Apply the four preset fields (`step_size_px`, `animation_time_ms`, `max_velocity`, `acceleration_max`) over current settings.
2. Pinned overrides regardless of path: `shift_wheel_behavior: "Preserve"`, `wheel_output_mode: "SmoothPulses"`, `easing_mode: "ExponentialOut"`, `animation_easing: true`. The `core` helper also resets `motion_options` to defaults; the frontend preview `F` does not (it only previews). **Recommended final mutation** (and verify against Tauri): reset V3 to legacy (`motion_options:{}`, `suspend_v3_motion:false`, `compositor_pacing:false`), then apply the pinned fields + preset + (Coder/Designer) modifier passthrough. See A39 / Appendix B Q5/Q13.
3. Use case only affects `modifier_passthrough`: `Coder` or `Designer` → `{ctrl:true, alt:true, clear_inertia_on_press:true}`; `Reader`/`General` → leave current value unchanged.
4. `"Just smooth it"` = `applyOnboardingPreset("General", "Balanced")` (no modifier passthrough change).
5. Backend sets `onboarding_completed_at` (Unix seconds; live `1797582095`), persists settings. `skip_onboarding()` also sets completion. `reset_onboarding()` clears it (no other changes).

**Onboarding preset table** (same 9 presets as §5.3):

| Feel option | Preset applied | step_px | anim_ms | max_velocity | accel_max | + pinned overrides | + modifier_passthrough |
|---|---|---|---|---|---|---|---|
| Glide / 滑行 | `mac_like` | 100 | 500 | 15 | 6 | shift Preserve, wheel SmoothPulses, easing ExponentialOut, easing on | unchanged unless Coder/Designer |
| Balanced / 平衡 (also "Just smooth it" via General) | `default` | 144 | 220 | 20 | 10 | same | same |
| Snappy / 迅捷 | `snappy` | 200 | 200 | 40 | 14 | same | same |
| (Coder/Designer + any feel) | — | — | — | — | — | — | `{ctrl:true, alt:true, clear_inertia_on_press:true}` |

**Known quirks/conflicts:** use case does **not** pick a preset (`Reader→reading`, `Coder→snappy`, `Designer→design` mapping exists only in unused core helper `suggested_preset`; landing "smart defaults for your work" overstates); onboarding does not select language; onboarding reachable feels/presets are only 3 of 9.

### 4.5 Backup & restore (`B:1-309`; About tab right column)

| Control | Labels (en / zh) | Behavior |
|---|---|---|
| Card title / desc | `backup.title` Backup & restore / 备份与恢复; `backup.description` Export your settings to a JSON file or restore from a backup. Useful when moving to a new machine. / 将设置导出为 JSON 文件,或从备份中恢复。在迁移到新机器时很有用。 | — |
| Export settings | `backup.export` Export settings / 导出设置 | Calls `export_settings()` → backend shows native **Save** dialog, writes entire settings JSON (incl. profiles/app maps/device profiles), returns path string (falsy on cancel → silent). Success toast + inline `backup.exported_to` **Settings exported to {{path}}** / **设置已导出到 {{path}}**; failure inline `backup.export_error` **Could not export settings.** / **无法导出设置。**; inline status auto-clears after 4 s |
| Import settings | `backup.import` Import settings / 导入设置 | Opens hidden `<input type="file" accept="application/json,.json">` (browser file picker, not native dialog). Disabled while write-locked. |
| Write-lock card | `backup.write_locked_title` Settings writes are locked / 设置写入已锁定; `backup.write_locked_future_schema` Your settings file on disk uses a newer schema version. Automatic saves are paused to avoid overwriting it. / 磁盘上的配置文件使用了更新的结构版本。已暂停自动保存以防覆盖。; `backup.write_locked_corrupt` Your settings file on disk could not be parsed and was backed up. Automatic saves are paused until you reset or unlock. / 配置文件无法解析并已备份。在重置或解锁前已暂停自动保存。; `backup.write_locked_backup` Backup saved to: {{path}} / 备份路径: {{path}} | Shown when `get_settings_load_status()` reports `{write_locked:true, error_kind, backup_path}`. `error_kind` starting with `"UnsupportedSchema"` → future-schema copy; anything else → corrupt copy. Backup path line only when present |
| Reset & unlock | `backup.reset_and_unlock` Reset to defaults & unlock / 重置为默认并解锁; inline confirm: `backup.reset_confirm_prompt` This will replace your settings with defaults and unlock saving. Continue? / 这将用默认设置替换当前配置并解除写入锁定。是否继续？; `backup.reset_confirm_action` Confirm reset / 确认重置; `common.cancel` Cancel / 取消 | Confirm → `reset_corrupt_settings({resetToDefaults:true})` → reload store; success inline `backup.unlocked` **Settings unlocked and saved.** / **已解锁并保存设置。**; failure `backup.unlock_error` **Could not unlock settings file.** / **无法解锁配置文件。** |
| Keep current & unlock | `backup.unlock_keep_current` Keep current & unlock / 保留当前设置并解锁 | `reset_corrupt_settings({resetToDefaults:false})` → same reload/toasts |
| Locked import notice | `backup.import_disabled_write_locked` Unlock or reset settings above before importing a backup. / 请先在上方解锁或重置设置，然后再导入备份。 | Shown under buttons when locked; import selection rejected with `backup.import_write_locked_error` **Settings are write-locked. Unlock or reset them above before importing.** / **设置当前处于写入锁定状态。请先在上方解锁或重置后再导入。** |
| Import flow | Confirm: `backup.confirm_import` Import will overwrite your current settings. Continue? / 导入将覆盖您当前的设置。是否继续？ (**native `window.confirm`**, not a custom dialog); success `backup.imported` Settings imported. Reloading… / 设置已导入。正在重新加载…; parse failure `backup.import_error` Could not parse backup file. Make sure it was exported from SmoothScroll. / 无法解析备份文件。请确保它是从 SmoothScroll 导出的。; save failure `backup.import_save_error` Backup file is valid, but saving settings failed. / 备份文件有效，但保存设置失败。 | Read file text → `JSON.parse` → require non-null object containing **all** of `step_size_px, animation_time_ms, max_velocity, acceleration_max, tail_to_head_ratio, language, theme` (no schema-version check); reject otherwise. Confirm; reject if locked. `save_settings(parsed)` — **replace/overwrite**, not merge; backend fills missing fields with defaults and sanitizes/clamps/canonicalizes. Reload store; if `parsed.language` is a supported locale and differs, load locale + `change_language` (errors swallowed). Toast + inline; if save response has `hotkey_error`, extra toast `errors.save_ok_hotkey_failed`. Errors whose message matches `/write.?lock/i` map to write-lock error |
| Legacy/unused copy | `support.*` copy keys etc. | export/import file format: full settings object; no separate versioned backup envelope. `backup.write_locked_title` etc. |

### 4.6 What's New, announcement banner, forced update

**What's New modal** (`W:1-247`; mounted unconditionally in SettingsPage):
- Version = `app_version`. Changelog = bundled `CHANGELOG.md` compiled into the app bundle (the `.research/extracted/assets/CHANGELOG-Dh1HB4VR.js`; the root repo `CHANGELOG.md` is stale). Auto-opens when `localStorage["ss.whatsnew.lastSeenVersion"]` is absent **or** `versionCompare(appVersion, lastSeen) > 0` **or** a `whatsnew:open` window event was fired. About → "Show release notes" fires `whatsnew:open`, re-opening even after dismiss.
- Dismiss: **Got it** button `whatsnew.dismiss` **Got it** / **知道了**; Esc/overlay close also dismisses; sets `localStorage["ss.whatsnew.lastSeenVersion"] = appVersion`; closes (tolerates storage failure). **Nuance:** localStorage is written only when the modal was **not** force-opened via `whatsnew:open` (`!i`); closing an About-opened "Show release notes" modal does not mark the version as seen, so it can auto-open again next launch (`W:119-125`).
- Modal (max-w 520px): Sparkles icon; title `whatsnew.title` **What's new** / **新功能**; `whatsnew.version_label` **Version {{version}}** / **版本 {{version}}**; `whatsnew.tagline` **Here's what changed since you last opened SmoothScroll.** / **这是您上次打开 SmoothScroll 后的更新内容。**; sections from the matched version entry only: `whatsnew.section_added` **Added** / **新增**, `whatsnew.section_fixed` **Fixed** / **修复**, `whatsnew.section_performance` **Performance** / **性能**, `whatsnew.section_changed` **Changed** / **变更**; bullets; if none of those sections: `whatsnew.minor_fixes_only` **Some bug fixes and small improvements.** / **一些错误修复和小幅改进。**; footer link `whatsnew.view_changelog` **View full changelog** / **查看完整更新日志** → external open `https://github.com/quangtruong2003/SmoothScroll/releases/tag/v<version>`.
- Parser: version headings `## [x.y.z] - date`; select exact app version, else highest patch of same `major.minor`, else newest; body until next version heading; only Added/Fixed/Performance/Changed accepted; bullets rendered; raw markdown not rendered. Tagline says "since you last opened" but only current version's section is shown (limitation).
- v1.41.0 content: Added "publish owner issue announcements to app"; Fixed "cancel opposing tail on reversal and preserve ease-out".

**Announcement banner** (`AnnouncementBanner`, v1.41.0; CH: "publish owner issue announcements to app"):
- Backend `get_announcement()` → `null` or `{id, title, body?, url?}`; refetched on window focus / visibility→visible; cached module-level for the boot burst. Hidden when `id === settings.dismissed_announcement_id` or locally dismissed this session.
- Settings variant (top of every tab): badge `announcement.badge` **Announcement** / **公告**, title, optional body (`whitespace-pre-line`), optional `announcement.open_link` **View details** / **查看详情** (only if `url` starts with `https://`; opens via `plugin:shell|open`), dismiss X `aria-label` `announcement.dismiss` **Dismiss announcement** / **关闭公告**.
- Tray variant (top of tray content, compact): no badge; title/body (max 3 lines); "View details" opens Settings instead of URL; X dismisses.
- Dismiss: local session id + `patchLocal({dismissed_announcement_id: id})` (no local save) + `dismiss_announcement({id})` (errors swallowed). Backend persists `dismissed_announcement_id`; if backend call fails, item stays hidden only until reload/refetch. Live `dismissed_announcement_id:null`.

**Forced update modal** (`ForcedUpdateModal`; boot state machine `I:13142-13311`):
- Only in main window (tray window skips accessibility/update checks). On boot: accessibility probe → update check via `plugin:updater|check` (5 s timeout); if update available → `show_main_window()` then state `update-required` → calls `resize_for_update`; trusted check runs in parallel (`is_trusted_device`, cached, default false). If not available → Settings.
- Modal (full window, after resize; resizable/DPI-aware since 1.37.1; 350×280 baseline per CH): no close X; title `forced_update.title` **Update required** / **必须更新**; description `forced_update.description` **A new version is available. You must update SmoothScroll to continue using it. (Current: v{{current}} → New: v{{latest}})** / Chinese; `forced_update.unknown_version` `?`; optional "What's new" notes from `update.body` (`forced_update.notes_heading` **What's new** / **更新内容**).
- Actions: `forced_update.install` **Download & install** / **下载并安装** → `download_and_install`; progress `forced_update.downloading` **Downloading… {{pct}}%**; button states `downloading_btn` **Downloading…**, `installed_btn` **Installed**; on finish auto-restart via `plugin:process|restart` and show `forced_update.restarting` **Update installed. Restarting…**; failure → `forced_update.error_generic` **Update failed. Please try again.** (parameterized `forced_update.error` unused). `forced_update.quit` **Quit app** / **退出应用** → `quit_app`.
- Trusted devices only (`is_trusted_device` true): `forced_update.skip` **Skip (trusted device)** / **跳过（受信任设备）** → `restore_window_size` then continue to Settings. Untrusted users have no skip.
- `is_trusted_device` also hides the sidebar BMC button. Its meaning is backend/build-config-defined (supporter/trusted-machine likely — ambiguous; verify).

### 4.7 Stats (hidden UI; `stats.json` still written)

- **No Stats tab is rendered in v1.41** (`tabs.stats.*` + `stats.*` 14 keys unused; `get_daily_stats` wrapper unused; no reset command/call site; hidden since CH 1.14.0 "hide stats tab"). Keep backend stats writing if `stats.json` parity matters; do **not** build a Stats tab unless product chooses to restore it (then use the existing labels: `stats.title` **Your stats (local only)** / **您的统计(仅本地)**; `stats.description` **These numbers stay on your device. Nothing is uploaded.** / **这些数据保留在您的设备上,不会上传任何内容。**; `stats.sessions` Sessions/会话数; `stats.using_for` Using for/使用时长; `stats.reset` Reset stats/重置统计; `stats.confirm_reset`; `stats.today` Today's Scroll Stats/今日滚动统计; `stats.distance` Distance/距离; `stats.active_time` Active/活跃; `stats.notches` Notches/刻度; `stats.top_apps` Top Apps/常用应用; `stats.peak_velocity` Peak velocity/峰值速度; `stats.profile_switches` Profile switches/配置切换; `stats.notches_sec` notches/sec/刻度/秒).
- File `%APPDATA%\SmoothScroll\SmoothScroll\config\stats.json` — single current-day object, rolled over when local date changes; pretty JSON; written by backend. Shape (live):

```json
{
  "date": "2026-12-18",
  "total_scroll_distance_px": 9317467.0,
  "total_notches": 15067,
  "active_time_ms": 667245,
  "app_distances": { "msedge": 6291512.0, "Code": 1596208.0, "QQ": 62151.0, "Feishu": 285935.0, "Weixin": 1081661.0 },
  "profile_switches": 0,
  "peak_velocity": 19.565537299287044
}
```

- Conflicts/notes: live `app_distances` keys are **not canonical** (`Code`, `QQ`, `Feishu`, `Weixin`, `msedge` — mixed case); core stats helper canonicalizes keys (lowercase, strip `.exe`) → live writer is Tauri backend or stats keys are display names. Peak velocity unit ambiguous (px/s per core comment vs `stats.notches_sec`; 19.57 is implausible as px/s; likely notches/s or normalized) — verify with backend/engine. `core` `StatsTracker` supports record distance/velocity/profile switch and `top_apps(limit)`; no history/timeframes. **Native 2.0.0:** `StatsTracker` removed; core `stats` is pure `DailyStats`, app `config` owns `stats.json` load/rollover/write (`load_stats`/`write_stats`).

### 4.8 Permission gate and platform status (app-level, before Settings)

- Boot accessibility probe (`I:13221-13244`): Linux → `get_platform_status().accessible`; macOS/Windows → `accessibility_status()`; **errors are treated as granted**. If not granted → `PermissionGate` full-window; on granted → update check → Settings.
- **Windows behavior in v1.41 is under-specified/misleading:** the gate uses the macOS copy/layout for non-Linux: title `permission.title` **Accessibility access required** / **需要辅助功能权限**; subtitle `permission.windows_subtitle` **SmoothScroll needs Accessibility permission** / **SmoothScroll 需要辅助功能权限** (same text as macOS subtitle); body `permission.macos_body` **Open System Settings → Privacy & Security → Accessibility and enable SmoothScroll.** (macOS-specific instructions!) on Windows too; primary button `permission.open` **Open System Settings** / **请求权限** → `accessibility_request_prompt()`; secondary `permission.check_now` **I just granted it — check now** / **我刚刚已授权 — 立即检查**; `permission.checking` **Checking...**; `permission.polling` **Watching for permission. I'll continue automatically once granted.** — auto-poll runs **only on macOS** (`IS_MAC`), so Windows users must click "check now". No Linux-style status pills on Windows. (screens-analyst; `PG`).
- What `accessibility_status` means on Windows (hook installed / WinEvent / UAC) should be determined by backend owner; for personal Windows use, likely return `true` when the mouse hook is healthy and false when hook install failed (then gate offers retry through check-now). `retry_hook_install` is only wired on Linux in v1.41; Windows hook retry should be mapped to `accessibility_status`/`retry_hook_install` as appropriate. Logs: `%APPDATA%\SmoothScroll\SmoothScroll\config\logs\softscroll.YYYY-MM-DD` (live file `softscroll.2026-12-18`, 4.3 MB).
- Linux flow (not needed for personal Windows; full labels in `permission.linux_*`): uinput/evdev/input-group/udev-rule status pills, manual commands, pkexec setup (`setup_linux_udev_permissions`) and relogin hints. macOS: accessibility polling 500 ms → 800 ms → 2 s → 5 s, max 20 attempts before 5 s steady.

---

## 5. Profiles, presets, routing precedence, exclusions, special app lists

This section separates **documented contract** (UI copy, i18n, changelog, landing docs, live data) from the **inferred engine-routing model** used by the in-progress rewrite (`crates/smoothscroll-core/src/routing.rs`, cited as `routing.rs`). Routing order inside the hook dispatch is not observable in the frontend; the model below should be validated against the engine/WASM oracle and Windows behavior tests before being treated as final.

### 5.1 Profile selection precedence (documented)

From `app_profiles.description` (en/zh) and CL 1.36 ("scope per-app profile assignments to a monitor", "resolve app-monitor binding against cursor window monitor"):

**App on Monitor > App (all monitors) > Monitor > Global default**

1. `app_monitor_profiles` entry matching canonical `process_name` **and** the monitor device name (the monitor under the cursor / foreground window's monitor, `\\.\DISPLAYn`): profile id or `"__disabled__"`.
2. `app_profiles` entry for canonical process name (all monitors): profile id or `"__disabled__"`.
3. `monitor_profiles` entry for the monitor device name: profile id.
4. Global settings.

Details/edge cases (`routing.rs` model + store/UI evidence):
- Monitor matching: cursor-window monitor (`CL 1.36` "resolve app-monitor binding against cursor window monitor"); store/UI compare `device_name` from `list_monitors()`; `routing.rs` uses `MONITORINFOEXW.szDevice` for the foreground window's monitor. Case-insensitive device-name compare; process compare canonicalized (strip `.exe`, trim, lowercase).
- Unknown/missing profile id: fall through to next level (later level) rather than blocking; `ProfileChoice::Global` if no match. `app_monitor_profiles` with `"__disabled__"` behaves as Disabled.
- Disabled binding at any matched level (app-on-monitor, app, or profile choice) means pass-through raw input (no smoothing). In the UI, `"Disabled (pass-through)"` (`app_profiles.disabled`; tray `tray.profile_disabled`) is the value.
- A `monitor_profiles` binding only selects a profile; a per-app binding always wins over the monitor binding (even when the app binding is "Disabled"), and an app-on-monitor binding wins over an app-level binding. Monitor description in zh says "应用配置文件始终优先" (app profile always takes priority), consistent with the en `app_profiles.description` order.
- `active_profile` is legacy/backend-only and does **not** participate in v1.41 frontend selection; per-app/monitor assignment and global settings are the sources.
- Profile editor's overlay: all 22 `ScrollProfile` fields replace the corresponding global fields; fields absent in a profile fall back to global at runtime (fresh profiles from `create_profile` should carry full defaults; the backend's tolerant lookup). Note the frontend `Ti` helper for previews replaces a missing `motion_options` with `{}` (quirk; runtime routing should treat missing profile `motion_options` as inherit-or-default consistently — decide and test; `routing.rs` overlays the profile's `motion_options` clone).
- Assigning from UI: `assign_app_profile({processName, profileId, deviceName|null, friendlyName|null})`; `deviceName:null` → app-level; non-null → app+monitor binding. Unassign: `unassign_app_profile({processName, deviceName|null})`. `"__disabled__"` as `profileId` = disable (pass-through).
- App list canonicalization: store canonicalizes `process_name` and keys with `jl` (strip `.exe`, whitespace collapse, lowercase). For display, app rows show the process name as stored/foreground canonical-ish; avoid duplicate keys differing only in case/`.exe`. `cleanupNativeDisabledApps` uses `unassign_app_profile(name, null)` with `.exe` display names and relies on backend canonicalization.

### 5.2 Effective routing model (candidate; verify with engine/WASM + Windows tests)

`routing.rs` currently resolves a wheel event in this order. **Bold** items are directly supported by UI copy/changelog/landing; the rest is inferred/needs validation:

1. **Own-window events** (target belongs to SmoothScroll UI/tray panel): never capture/pass through.
2. **Elevated target** (foreground window runs as administrator/UAC): pass raw (landing FAQ: "passes raw input to elevated (administrator / UAC) windows"; "elevated windows receive raw input unless SmoothScroll also runs elevated"). Anti-cheat friendly.
3. **Device profile mode** (`device_profiles` matched by lowercased `device_key`): `enabled:false` → **Bypass (raw)** pass through; `enabled:true` → **Force enabled**, which overrides global disable, auto-disable-Windows-apps, legacy exclusions, disabled profile bindings and device bypass. (Game mode still passes; elevated/own window still pass.)
4. **Global kill switch** `enabled:false` → pass (unless device forced).
5. **Game mode**: if `game_mode_enabled` and foreground process matches any `game_mode_known_apps` (canonical compare: strip `.exe`/path, lowercase) → pass raw (paused). No per-app/profile game-mode override exists in v1.41. Known games win over app profiles and force-enable (the intent: raw input for games).
6. **Auto-disable in Windows apps**: if `auto_disable_windows_apps` and target is a built-in Windows/UWP app with native smooth scroll (`Notepad`, Settings, Photos, Calculator, Microsoft Store/ApplicationFrameHost etc. — backend determines the set) and **not** `force_enable_all_apps` and not device-forced → pass raw. `Force Smooth on All Apps` overrides; landing FAQ notes "some WinUI surfaces may still ignore synthetic wheel events".
7. **Legacy exclusions** `excluded_apps`: canonical match and not device-forced → pass. (No UI in v1.41; superseded by `app_profiles[app]="__disabled__"`. Keep for config compatibility; should behave like Disabled.)
8. **Profile resolution** (§5.1). If result is Disabled and not device-forced → pass raw. If a profile → overlay its 22 fields on global effective config. Else global.
9. **Device profile overlay** (other than mode): `step_size_px`, `animation_time_ms`, `speed_multiplier` (multiplicative on effective speed scale), `reverse_wheel_direction`, `horizontal_smoothness`, `high_res_soft_knee_boost`, `high_res_grab_grace_ms`, `high_res_threshold`. Unexposed fields apply when present. **Native update 2026-12-19:** profile `reverse_wheel_direction` and `horizontal_smoothness` are now overlaid onto effective config (device > profile > global) and applied; horizontal=false passes physical horizontal input through like the global switch.
10. **Direction & axis**:
    - Base reverse: `reverse_wheel_direction` (device override ?? profile/global) flips sign; `horizontal_invert` flips horizontal sign (global; not in profile? — `horizontal_invert` is global only; profile has no field). **Native update 2026-12-19:** reverse now applies to physical horizontal input too and composes with `horizontal_invert` (both false default unchanged; physical horizontal still requires horizontal_smoothness).
    - Vertical-to-horizontal: `vertical_to_horizontal_apps` canonical match **or** selected profile `vertical_to_horizontal:true` → treat vertical input as horizontal. Docs: "Map vertical wheel input to horizontal scrolling in this app". Changelog 1.28.x: "scroll horizontally while holding shift", "inject native shifted wheel for horizontal scroll", "preserve browser shift wheel smoothing".
    - Shift conversion: when `shift_wheel_behavior === "ConvertToHorizontal"` (profile or global) and Shift is held on vertical wheel → horizontal scroll, direction like Shift+Wheel (up → left; reverse + horizontal_invert applied). When `Preserve`, Shift+Wheel is smoothed as vertical (preserving Shift; CH 1.32 "preserve Ctrl, Shift, Alt … semantics while smoothing"). `ConvertToHorizontal` is explicit opt-in (user live config has it on).
    - Physical horizontal/tilt wheel: only smoothed when `horizontal_smoothness` is true; otherwise pass raw (CH 1.34 turned off by default). When smoothed, axis horizontal; invert applies; horizontal speed uses same engine (separate axis state; "direction sync" legacy field not used).
11. **Ctrl+Wheel (zoom)**: dedicated zoom path only when Ctrl is the **isolated** modifier (no Alt/Shift) and `modifier_passthrough.ctrl` is off. Documented (SEO): ctrl passthrough on → raw; ctrl passthrough off + `smooth_zoom` off → **regular smoothed Ctrl+Wheel with Ctrl preserved**; ctrl passthrough off + `smooth_zoom` on → smooth zoom with `zoom_invert`/`zoom_sensitivity` (profile ?? global), emitted as Ctrl+Wheel (synthesized modifier; `SendInput`). **Conflicts:** `routing.rs` passes Ctrl+Wheel raw when `!smooth_zoom` (divergence from SEO); model also passes raw when `wheel_output_mode===Raw`; Ctrl+Shift/Ctrl+Alt → raw ("gate tauri zoom on isolated platform modifier"); `modifier_passthrough` has no UI (onboarding Coder/Designer turns it on, silently disabling smooth zoom); `modifier_passthrough.ctrl/alt` are backend flags. See §6.1/§6.3.
12. **Alt+Wheel**: `modifier_passthrough.alt` true → pass raw (Alt menus / app shortcuts; enabled by onboarding for Coder/Designer). `false` → Alt+Wheel is smoothed with Alt preserved **or** precision if Alt is the precision modifier — the Alt-precision rule is an unverified `routing.rs` assumption, not artifact-backed (§6.4). Alt+Shift / other combos unspecified; verify with engine/native tests.
13. **Touchpad**: requires `touchpad_smoothing_enabled`; else pass raw (use native touchpad behavior). Pixel multiplier scales raw deltas; acceleration factor passed to engine. Source classification: `Wheel` (standard notches, delta multiples of 120), `HighResWheel` (fine deltas), `Touchpad` (precision touchpad; OS marker / delta magnitude; CH 1.34 "classify touchpads by OS marker and delta-magnitude evidence"). `get_input_source` reports last/current source for Devices UI; `input-source-changed` event updates it.
14. **Quick / precise scroll** (vertical, non-zoom): **quick** = holding the configured `quick_scroll_modifier` (`none`/`ctrl`/`alt`/`shift`/`ctrl_alt`) multiplies speed by `quick_scroll_multiplier` (1–10, default 2.5). **precise** = holding "the precision modifier" multiplies by `precise_scroll_multiplier` (0.05–1, default 0.35); **the key is not documented** (`routing.rs` assumes Alt alone, no Ctrl/Shift). Overlaps with Ctrl zoom/passthrough, Alt passthrough, Shift conversion, Ctrl+Alt, quick=Alt are undefined; model order: passthrough > zoom > Shift conversion > quick > precise(Alt). "Speed factor" may mean target travel or velocity; verify. Global only (not per-profile). See §6.4. **Native update 2026-12-19:** quick chord is resolved before Ctrl zoom/passthrough, so all five modifiers including `ctrl` and `ctrl_alt` are reachable; non-matching chords keep previous passthrough/zoom behaviour. Engine now floors effective speed cap at 600 px/s (UI/sanitize min aligned); Physics applies `<1` speed/span/precision factors.
15. **High-resolution wheel**: `InputSource::HighResWheel`; `high_res_soft_knee_boost` (0–4), `high_res_grab_grace_ms` (0–1000; device 2000), `high_res_threshold` (device only, default 30 — **ignored by the WASM engine and native engine; compat field only**). WASM kind=1 behavior is now verified by 104 high-res oracle vectors: soft-knee velocity estimator + `1+min(boost,4)·v/(v+800)`, flick disabled, Adaptive forced to Physics, stop-grace 300-unit drains; see `docs/evidence/oracle-vector-report.md` and `docs/research/engine-v3.md` §8.5. Precision modes in V3 (`motion_options.precision`) interact: Fine (1) vs Legacy/V3 (12) output units.
16. **Screen-span normalization** (`screen_span_scale`): WASM factor `clamp(monitor_height_px/1080, 0.85, 1.35)` multiplies target distance after the high-res soft-knee factor (verified via patched ctx+56 oracle probes); the host maps the foreground window's monitor physical height (`list_monitors().rect.bottom-top`) to the factor. Profile does not expose `screen_span_scale` (global only).
17. **Output mode / compatibility**:
    - `wheel_output_mode` enum: `SmoothPulses` (default; smooth pulses through the easing/V3 engine), `PreserveWholeNotches` ("Preserve whole wheel steps": smooth motion but emitted as whole-notch steps / no fractional pulse output — engine/emitter detail), `Raw` ("Native/raw": let the original wheel event through untouched).
    - `Raw`: "Native/raw" — untouched/native wheel ticks; "usually bypasses smoothing" (SEO). Docs do not define whether Raw still smooths Ctrl+zoom, Shift conversion, V2H, or quick/precise; `routing.rs` lets zoom/Shift/V2H through Raw but not quick/precise, and passes Raw before discrete — **unverified**. Decide and test.
    - `discrete_wheel_apps`: apps in a hidden backend list (e.g. REAPER) route to whole-notch output (`PreserveWholeNotches`, V3 off). Docs say "automatic for REAPER" and SEO says discrete compatibility can override Native/raw, but live list is `[]`, no UI writes it, and `routing.rs` checks Raw before discrete — **unresolved** (mechanism, precedence, auto-population). CH 1.34 "route discrete-wheel apps like REAPER to whole-notch output"; CH 1.29 "pass raw wheel events through over discrete controls" is older/ambiguous.
    - V3 native path only when: `engine_timing === "windows"` ∧ `!suspend_v3_motion` ∧ `animation_time_enabled` ∧ effective `wheel_output_mode === "SmoothPulses"` ∧ derived mode ≠ Legacy ∧ not instant. Otherwise legacy motion; Pulse falls back to QuinticOut; `compositor_pacing` applies only on V3/Windows path (worker reports active/fallback). (WASM probe: `{}` defaults are Windows timing; `engine_timing:"legacy"` makes coarse 12-px pulses even with precision `unit`; `suspend_v3_motion` + Pulse → legacy coarse QuinticOut; `wheel_output_mode`/`compositor_pacing`/`animation_time_enabled` are not modeled in A/B wasm.)
    - `animation_time_enabled:false` or Reduce Motion (`Always`, or `Auto` + OS reduce-motion) → instant full travel (no smoothing animation); still captured/emitted? "scroll becomes instant instead of smooth" — emit target delta immediately (engine contract; instant path may bypass V3).
18. **Emission / down-stream**: engine produces pixel deltas at display pacing (legacy timer at 120 Hz-ish or compositor-aware pacing on Windows); mouse hook injects output; must not re-capture own synthetic output; target app gets wheel/scroll events (semantic wheel output modes). Hook must skip SmoothScroll's own windows; anti-cheat/elevated bypass; single instance.

### 5.3 Presets — full table (9 presets, `Ai`/`Pi`; `S:5545-5553`, `presets.*`)

| id | Label en / zh | Description en / zh | step_px | anim_ms | max_velocity | accel_max | Onboarding feel |
|---|---|---|---|---|---|---|---|
| `slow` | Slow / 慢速 | Short, slow glide that is easy to follow / 步幅短、速度慢，易于跟读 | 80 | 600 | 10 | 4 | — |
| `default` | Default / 默认 | Recommended for most people / 推荐大多数人使用 | 144 | 220 | 20 | 10 | Balanced / 平衡 |
| `fast` | Fast / 快速 | Moves further with smooth momentum / 滚得更远，惯性顺滑 | 160 | 280 | 30 | 10 | — |
| `snappy` | Snappy / 极速 | Far and quick, stops crisply — great for code / 又远又快，停得干脆，适合编程 | 200 | 200 | 40 | 14 | Snappy / 迅捷 |
| `mac_like` | Mac-like / Mac 风格 | Gentle macOS-style glide for browsing / macOS 式轻柔滑动，适合浏览 | 100 | 500 | 15 | 6 | Glide / 滑行 |
| `linear` | Linear / 线性 | No acceleration, every notch moves the same / 无加速，每格滚动距离相同 | 120 | 360 | 5 | 1 | — |
| `office` | Office / 办公 | Steady steps for Word, Excel, and PDFs / 适合 Word、Excel 和 PDF 的均匀步幅 | 120 | 250 | 15 | 4 | — |
| `design` | Design / 设计 | Small, precise steps for Figma and Photoshop / 适合 Figma、Photoshop 的小而精准步幅 | 60 | 150 | 5 | 1 | — |
| `reading` | Reading / 阅读 | Soft, small steps for long articles and e-books / 适合长文和电子书的小而柔和步幅 | 90 | 450 | 12 | 3 | — |

- Presets only change these four fields; they do **not** touch easing, direction, V3, zoom, quick/precise, or modifiers. Applying via Scroll tab: `patch(preset)` + save immediately. Applying via profile editor: preset + confirm (`profiles.apply_preset_*`), overwrites only those four profile fields.
- "Current preset" detection: exact equality on all four values; else Custom (`presets.custom`; custom hint links to Advanced tab).
- `presets.currently` ("Currently: {{preset}}") is unused.
- Scroll tab and profile editor render **all 9**; landing docs claim 6 presets and "Slow, Mac-like, Snappy" in profile editor (stale / CH 1.40 "simplify presets" not in v1.41 bundle). `core::presets::ALL` = 6 (Slow..Linear) vs `ALL_WITH_SUGGESTIONS` = 9 — align the rewrite on 9 for UI parity.
- **Onboarding preset table** is in §4.4 (feel → mac_like/default/snappy + pinned `shift_wheel_behavior=Preserve`, `wheel_output_mode=SmoothPulses`, `easing_mode=ExponentialOut`, `animation_easing=true`; Coder/Designer set `modifier_passthrough={ctrl:true,alt:true,clear_inertia_on_press:true}`).
- Profile suggestion presets (`suggest_profile_for_app`): UI shows a suggestion card for recognized categories (Browser/Ide/Office/Pdf/Terminal/Chat/Media/Game) with either Disabled or "Custom preset ({{step}}px, {{ms}}ms)"; "Use suggestion" creates `"<category_label> (auto)"` and applies `preset.data` (at least step/animation; likely full four fields) then assigns. Exact backend table not in artifacts.

### 5.4 Game mode

- **Global only**: `game_mode_enabled` (default true), `game_mode_known_apps` (default 28, live 28, editable). No per-profile/per-app game mode.
- **Default 28 known games** (exact order/spelling in live + core; match is canonical, so `.exe`/case don't matter): `LeagueOfLegends.exe`, `VALORANT.exe`, `csgo.exe`, `cs2.exe`, `dota2.exe`, `ApexLegends.exe`, `RainbowSix.exe`, `FortniteClient-Win64-Shipping.exe`, `PUBG.exe`, `GTA5.exe`, `RDR2.exe`, `eldenring.exe`, `Cyberpunk2077.exe`, `witcher3.exe`, `MinecraftLauncher.exe`, `javaw.exe`, `RocketLeague.exe`, `Overwatch.exe`, `Overwatch2.exe`, `WoW.exe`, `ffxiv_dx11.exe`, `warframe.exe`, `factorio.exe`, `Terraria.exe`, `StardewValley.exe`, `ETS2.exe`, `ats.exe`, `dishonored2.exe`.
- Behavior: when foreground process is a known game and `game_mode_enabled`, smoothing pauses and raw wheel goes to the game (anti-cheat; no injection into game processes). Status row uses `get_game_mode_status()` + `game-mode-changed` event (bool). Adding/removing uses `add_known_game`/`remove_known_game` commands **and** patches `game_mode_known_apps` (persisted by `save_settings`); duplicates are case-insensitively rejected in UI. Backend must stay in sync (commands may validate/cache or persist too; avoid double-append).
- Icon set: 28 bundled PNGs (`assets/<name>-<hash>.png`; mapping by lowercased exe basename without `.exe`: apexlegends, ats, csgo, cs2, cyberpunk2077, dishonored2, eldenring, ets2, factorio, fortniteclient-win64-shipping, gta5, javaw, leagueoflegends, minecraftlauncher, overwatch, overwatch2, pubg, rdr2, rocketleague, stardewvalley, terraria, valorant, warframe, witcher3, wow, dota2, ffxiv_dx11, rainbowsix). Custom games: `get_known_game_icons({names})` returns `{[exe_name]: base64Png}` (batched 24); fallback gamepad icon. Game catalog from `get_game_catalog()` → `{exe_name, display_name}`; search/add in Game mode tab (§3.7).
- When paused, raw notches pass straight through; game mode takes precedence over profiles/force-enable in the model (verify device-forced override; current model does **not** exempt game mode from device forced).

### 5.5 Auto-disable in Windows apps, UWP, force-enable, exclusions

- **Auto-disable in Windows apps** (`auto_disable_windows_apps`, default true, live true): pauses smoothing inside built-in Windows apps that already have native smooth scrolling (landing: Notepad, Settings, Photos, Calculator, Microsoft Store, ApplicationFrameHost; "SmoothScroll will resume automatically when you switch away"). It is a pass-through, not a permanent disable.
- **Force Smooth on All Apps** (`force_enable_all_apps`, default false [docs/core], live true): overrides auto-disable for Windows native apps. Landing FAQ: some WinUI surfaces may still ignore synthetic wheel events; elevated windows still receive raw input. Note default discrepancy: docs/core false, live true (user opted in).
- **Auto-disabled app bindings cleanup**: when auto-disable is turned off, frontend removes `"__disabled__"` entries for `Notepad.exe`, `SystemSettings.exe`, `ApplicationFrameHost.exe`, `CalculatorApp.exe`, `Photos.exe`, `WinStore.App.exe` if present (`I:13663-13683`, `cleanupNativeDisabledApps`, runs after `saveNow()`). This implies older versions/backends may materialize auto-disabled apps as `app_profiles` entries; v1.41 routing likely uses target detection instead. Keep cleanup for migration cleanliness.
- **Exclusions**: v1.41 UI has **no Excluded Apps section**; exclusion = `app_profiles[canonical] = "__disabled__"` (Apps tab select "Disabled (pass-through)" / tray "Disable for this app"), plus legacy `excluded_apps` list (no UI). `excluded_apps` should behave as Disabled/pass-through for compatibility. `excluded.*` i18n keys are legacy except dialog strings reused by assigning apps.
- Tray current-app toggle: if `is_excluded` → smoothing disabled; toggling ON removes app-level binding (`unassign_app_profile(process, null)`), toggling OFF creates `"__disabled__"` binding. This may clear a profile assignment for the app (intended: ray's toggle overrides app-level).
- All exclusions/auto-disable are bypassed by a device profile with `enabled:true` (model); game mode still applies.

### 5.6 Discrete-wheel apps and vertical-to-horizontal apps

- **`discrete_wheel_apps`** — config/backend-only list (no UI/i18n/selector; live `[]`); canonical process keys. Claimed behavior: matching apps (e.g. REAPER) get **whole-notch output** (`PreserveWholeNotches`, compatibility output, V3 off) instead of smooth sub-notch pulses. Evidence: CH 1.34 "route discrete-wheel apps like REAPER to whole-notch output", "add engine timing switch and discrete-wheel app settings"; landing recipe "Preserve whole wheel steps (automatic for REAPER)"; SEO "app-specific discrete-wheel compatibility can override Native/raw". **Unresolved:** live list empty yet docs say automatic ⇒ either built-in/backend heuristic or defaults live outside the file; no UI writes it; `routing.rs` checks Raw before discrete and would let Raw win (contradicts SEO). Decide mechanism (built-in list vs config), canonicalization, precedence vs Raw/excluded/Disabled/game mode/UWP/device force, and whether V3 is always off for these apps. No changelog entry for quick/precise/V2H/edge; discrete has 1.34.
- **`vertical_to_horizontal_apps`** — UI-managed list (per-app V2H icon button in Apps tab; non-monitor rows, hidden when app is Disabled; `aria-pressed`, tooltip `app_profiles.vertical_to_horizontal_title`), plus per-profile `vertical_to_horizontal: bool` (profile editor switch, same title/desc). Canonical process keys; list toggled via `patch` (debounced save). Effect: plain vertical wheel input is mapped to horizontal scrolling for that app/profile (works without Shift); docs: "Map vertical wheel input to horizontal scrolling in this app"; no changelog entry (UI/schema only). **Unresolved:** OR vs profile-wins (`routing.rs` ORs them); direction convention (mirror Shift conversion: up → left/right?), whether `reverse_wheel_direction`/`horizontal_invert` apply (apply by analogy: reverse applies to shift conversion per CH 1.32; `horizontal_invert` applies to horizontal); whether `horizontal_smoothness` gates it (model: no); overlap with Shift conversion and quick=`shift`; V2H button hidden for monitor-scoped bindings (only app-level rows can toggle).
- **`excluded_apps`**, **`discrete_wheel_apps`**, **`edge_scroll_*`**, **`modifier_passthrough`**, **`direction_sync_enabled`**, **`active_profile`**: no UI; see §2.6. For personal Windows use: preserve, do not expose; optionally add a hidden diagnostics/config path.

### 5.7 Conflict/ambiguity register for routing

1. **`modifier_passthrough` is invisible in UI but affects Ctrl/Alt semantics.** Defaults false/false; only onboarding Coder/Designer (and config/import) sets ctrl+alt true. Latest SEO prose says Ctrl passthrough on → raw; off + smooth_zoom off → regular smoothed Ctrl+wheel with Ctrl preserved; off + smooth_zoom on → dedicated smooth zoom. `routing.rs` instead passes Ctrl+wheel raw when smooth_zoom off. No UI to undo; Alt semantics inferred only. See §6.1/§6.3.
2. **Precision-scroll modifier = unknown.** UI says "the precision modifier" but names no key; `routing.rs` assumes Alt alone, colliding with Alt passthrough and quick=Alt. Decide key, precedence (quick vs precise vs passthrough vs zoom vs Shift), and whether "speed factor" scales travel or velocity. Quick/precise are absent from changelog/docs (UI-only v1.41 feature; likely 1.39 engine tuning). See §6.4.
3. **`smooth_zoom=false` semantics conflict:** SEO says regular smoothed Ctrl+wheel with Ctrl preserved; `routing.rs` raw pass-through. Also whether `wheel_output_mode=Raw` disables smooth zoom; Ctrl+Shift/Alt handling. Verify against native/WASM.
4. **`wheel_output_mode` under-specified:** `PreserveWholeNotches` = whole 120-unit steps (docs) for DAWs/CAD; `Raw` = untouched native ticks ("usually bypasses smoothing"); precise output format, fractional accumulator, and how Raw interacts with zoom/Shift/V2H/quick/precise are undefined/untested. V3 only with SmoothPulses; discrete list forces whole-notch.
5. **`discrete_wheel_apps` hidden with live `[]` while docs say REAPER automatic**, and SEO says discrete can override Raw; `routing.rs` checks Raw first and would not auto-route REAPER. Decide built-in vs config list, precedence, and whether V3 is always off.
6. **Pass-through precedence is a design proposal, not documented** beyond profile priority (App on Monitor > App > Monitor > Global): own window, elevated, device bypass/force, global off, game mode, auto-disable, force-enable, legacy exclusions, Disabled binding, Raw, discrete, touchpad/horizontal smoothing off, reduce motion. Decide order and test; particularly game mode vs device Force enabled, force-enable vs excluded/Disabled/game mode, `Raw` vs discrete.
7. **Game mode vs device force-enable:** `routing.rs` does not exempt device-forced from game mode; recommend game mode wins for anti-cheat; document. `game-mode-changed` payload should be `bool`; `get_game_mode_status` bool. Add/remove both call backend command and patch settings — pick source of truth/order.
8. **Exclusions legacy vs app_profiles Disabled**: `excluded_apps` (no UI, live empty) vs `app_profiles[...]="__disabled__"`/`app_monitor_profiles` Disabled. Honor legacy list as Disabled; tray toggle only writes app_profiles (cannot clear a legacy entry); `is_excluded` in foreground context should reflect effective Disabled (app-level? app+monitor?); cleanup uses six Windows app names.
9. **Monitor profiles:** app-on-monitor > app > monitor > global; unknown profile id falls through (model); case-insensitive `device_name`; monitor selection uses cursor-window monitor; `monitor_profiles` unknown id after delete should not break; UI hides MonitorProfiles when no monitors.
10. **V2H:** OR vs override; reverse/invert/shift/quick interactions; horizontal smoothing gating; only app-level rows toggle. **`direction_sync_enabled`**: no semantics/UI; preserve only. **`active_profile`**: legacy; not used by v1.41 UI.
11. **Auto-disable/UWP target set:** backend-defined (six cleanup names + docs mention Edge/Notepad/Settings/Photos/Calculator/Microsoft Store); `force_enable_all_apps` overrides only auto-disable, not game mode/exclusions; elevated still raw. Cleanup on auto-disable off removes six `__disabled__` bindings after `saveNow`.
12. **`screen_span_scale`** uses the verified WASM factor `clamp(monitor_height/1080, 0.85, 1.35)` (1080 reference); **`high_res_threshold` default 30** is schema/device-profile only and is ignored by the WASM and native engine. High-res kind=1 behavior is verified against the patched WASM oracle (104 vectors); the A/B simulation wasm still does not model high-res.
13. **`quick_scroll_modifier` label translations**: ctrl/alt/shift/ctrl_alt English in zh (native key names); expected.
14. **Deep links:** `?section=`/`navigate-to` only recognizes `"excluded-apps"` → `apps`; tray Open Settings always opens default (`scroll`); fix mapping or document legacy-only.
15. **Split source of truth:** add/remove known game, set hotkey/autostart use `patchLocal` + command; save_settings persists; backend commands may also persist/emit `settings-changed`; avoid duplicate list appends and echo loops (payload must be full Settings).
16. **`suggest_profile_for_app` preset kinds/data**: only `"Disabled"` special-cased; other kinds + `data` keys backend-defined (likely step/animation + maybe four fields); auto-profile name `"<category_label> (auto)"`; category unknown suppressed.
17. **Per-profile defaults for missing fields:** profiles created by backend carry full defaults; imported/legacy profiles may omit fields. Runtime decide inherit-global vs profile defaults; `Ti` preview quirk (`motion_options ?? {}`) should not leak into routing without a decision.

---

## 6. Input handling semantics (UI + changelog + docs + candidate engine model)

No input-handling code lives in the frontend bundle; the frontend only edits settings and presents copy. The semantics below combine (a) exact UI copy/i18n, (b) bundled v1.41 changelog, (c) landing docs, and (d) the rewrite model in `routing.rs` / engine research. Items marked **[inferred]** are not directly stated by UI or docs and must be confirmed against the engine/WASM oracle and real Windows apps. Where sources conflict, the conflict is called out.

### 6.1 Modifier passthrough — Ctrl / Alt

**UI:** no controls, no labels, no i18n. `modifier_passthrough` is a persisted object `{ctrl: bool, alt: bool, clear_inertia_on_press: bool}` (defaults `{false,false,true}`; live same). Onboarding writes `{ctrl:true, alt:true, clear_inertia_on_press:true}` when the user picks **Coder** or **Designer** (§4.4); Reader/General/Just-smooth leave it.

**Documented behavior:**
- Landing FAQ: "SmoothScroll preserves Ctrl, Shift, and Alt modifiers during wheel events, and Scroll → Smooth zoom offers dedicated Ctrl + Wheel zoom smoothing (off by default). For untouched ticks in a specific tool, set its profile's Wheel compatibility to Native/raw or set the app to Disabled (pass-through)."
- Landing guide: "Ctrl + wheel passes through raw if Ctrl passthrough is enabled, or keeps its modifier during smoothing otherwise. Smooth zoom enables dedicated zoom handling when passthrough is off."
- CH 1.32.0: "preserve Ctrl, Shift, Alt, and physical horizontal wheel semantics while smoothing"; "preserve browser shift wheel smoothing"; "gate tauri zoom on isolated platform modifier"; "keep zoom pulses on legacy emitters"; "capture wheel modifiers at event boundary".
- CH 1.38.0: "Release synthesized modifiers after a partial Windows input batch." (modifier state must be restored/cleaned up).
- Historical: `preserve_wheel_shortcuts` i18n title/desc ("Preserve app wheel shortcuts" / "Smooth Ctrl, Shift, and Alt wheel actions without changing their shortcuts") is unused/absent → predecessor of semantic modifier handling.

**What the sources actually say (vs the rewrite model):**
- **Latest public prose (`landing/lib/seo/intent-pages.ts`, "SEO") is the only place that describes Ctrl passthrough as behavior:** "Ctrl + wheel can pass through raw when Ctrl passthrough is enabled. Otherwise, smoothing preserves Ctrl so apps can still recognize zoom; the optional Smooth zoom switch enables dedicated zoom handling when passthrough is off." And: "With Ctrl passthrough off, leaving Smooth zoom off uses regular Ctrl + wheel smoothing."
- **Therefore the documented semantics are:**
  - `modifier_passthrough.ctrl = true` → Ctrl+Wheel passes through **raw/untouched** to the app (no smoothing, no synthesized modifier; native zoom/command).
  - `modifier_passthrough.ctrl = false` (default) + `smooth_zoom = false` → Ctrl+Wheel is **smoothed as regular vertical scrolling while preserving the Ctrl modifier** (so the app still sees/uses Ctrl+wheel); this contradicts `routing.rs`, which passes Ctrl+Wheel raw when `smooth_zoom` is off — **see §5.2 item 11 and Appendix A8/A40**. Verify against engine/native behavior.
  - `modifier_passthrough.ctrl = false` + `smooth_zoom = true` → dedicated smooth zoom path: Ctrl+Wheel drives zoom with `zoom_invert` and `zoom_sensitivity`, emitted/injected as Ctrl+Wheel (synthesized Ctrl modifier; CH 1.25/1.26.1 `SendInput` instead of `PostMessageW`; "keep zoom pulses on legacy emitters").
  - Ctrl+Alt+Wheel / Ctrl+Shift+Wheel → not dedicated zoom ("gate tauri zoom on isolated platform modifier"); behavior is either raw pass-through or regular smoothing with modifiers preserved — **unspecified**; model passes raw; verify.
- **`modifier_passthrough.alt`**: symmetric to Ctrl is **only inferred** (no prose names Alt passthrough). `true` → Alt+Wheel raw (Alt menus / design-tool shortcuts); `false` (default) → Alt+Wheel smoothed with Alt preserved, or precision if Alt is the precision modifier (unverified assumption, §6.4). Onboarding Coder/Designer sets `alt:true`, strongly implying Alt+Wheel raw there.
- **`clear_inertia_on_press`** (default/live true): zero behavioral evidence; name implies clearing pending inertia/coast when a pass-through modifier is pressed so the raw gesture starts clean. Define in rewrite; likely should be honored when `ctrl`/`alt` passthrough fires while motion is active.
- **CH evidence:** 1.32.0 "preserve Ctrl, Shift, Alt, and physical horizontal wheel semantics while smoothing"; "capture wheel modifiers at event boundary"; "gate tauri zoom on isolated platform modifier"; 1.38.0 "Release synthesized modifiers after a partial Windows input batch."; 1.26.1/1.25.0 zoom injection via `SendInput`; 1.2.0 `ZoomEmitter`/`ZoomAxis`.
- **`routing.rs` current model (candidate, not artifact-backed):** Ctrl passthrough → pass; else if `!smooth_zoom` → pass raw; if `wheel_output_mode===Raw` → pass; else smooth zoom; Alt passthrough → pass; else Alt alone = precision; Ctrl+Alt/Ctrl+Shift → pass. **Conflicts:** (a) `smooth_zoom=false` raw vs SEO "regular Ctrl+wheel smoothing"; (b) Alt precision hardcoded vs no evidence and Alt passthrough/quick-alt; (c) `Modifier` precedence vs quick/precise; (d) `clear_inertia_on_press` unused in model.
- **Dead i18n:** `settings.preserve_wheel_shortcuts.{title,desc}` ("Preserve app wheel shortcuts" / "Smooth Ctrl, Shift, and Alt wheel actions without changing their shortcuts") has zero JS refs and is absent from live/core; likely renamed into the `ctrl`/`alt` flags — do not build UI for it.
- **Major UX gap:** `modifier_passthrough` has **no UI**. Only onboarding Coder/Designer (and config/import) can set it; users cannot turn it off in-app, and smooth zoom can be silently disabled by `ctrl:true`. Recommended rewrite fix: expose Ctrl/Alt passthrough (+ clear inertia) toggles, or ensure `smooth_zoom` overrides Ctrl passthrough; at minimum document.

### 6.2 Shift conversion and horizontal input

- **`shift_wheel_behavior`** (`Preserve` | `ConvertToHorizontal`; default `Preserve`, live `ConvertToHorizontal`). UI: Advanced › Direction › **Convert Shift + Wheel to horizontal** (`settings.shift_wheel_conversion.*`), on = ConvertToHorizontal.
  - `ConvertToHorizontal`: vertical Shift+Wheel is remapped to horizontal scrolling (explicit remap; UI copy: "Explicitly remap vertical Shift + Wheel to horizontal scrolling"; docs: "Horizontal scroll when Convert Shift + Wheel to horizontal is enabled"). Legacy ALWAYS: CH 1.28.1 "scroll horizontally while holding shift", "inject native shifted wheel for horizontal scroll"; CH 1.32 "add explicit Shift + Wheel conversion and wheel compatibility modes"; "apply reverse direction to shift conversion" (reverse/horizontal_invert apply to the converted axis).
  - `Preserve`: Shift+Wheel stays vertical, smoothed, with Shift preserved for the target app (CH 1.28.2 "preserve browser shift wheel smoothing", CH 1.32 "preserve … Shift … semantics while smoothing").
  - Per-profile override exists (`ScrollProfile.shift_wheel_behavior`); app/profile resolution picks it; default Preserve.
- **`horizontal_smoothness`** (default false [docs/CL 1.34], live true): smooth physical horizontal wheel / tilt-wheel input. When false, physical horizontal wheel events pass through raw ("use native horizontal behavior" implied); when true, routed through the engine on the horizontal axis. CH 1.34: "turn horizontal-wheel and zoom smoothing off by default on update". CH 1.32 "preserve physical horizontal wheel semantics while smoothing"; 1.28.0 "target horizontal wheel at child window"; 1.26.1 "drain registered profile horizontal scroll". Per-profile override exists; device `horizontal_smoothness` schema field unexposed.
- **`horizontal_invert`** (default/live false; global only): flips direction of smoothed horizontal scroll and Shift-converted / V2H scrolling. UI: Advanced › Direction › **Invert horizontal direction**.
- **`reverse_wheel_direction`** (default/live false; global + profile + device): flips vertical direction; CH 0.1.0 "Reverse-wheel-direction toggle (applies to both axes)" → apply to both vertical and horizontal (model applies to vertical and converted horizontal; physical horizontal reverse should also apply — verify); docs: "Reverse direction: Invert the scroll direction (natural-style)".
- **`direction_sync_enabled`** (bool, default/live false; backend-only legacy): no UI/i18n; CH 0.1.0 "wire direction sync in SettingsStore", "add missing direction_sync_enabled to settingsStore test fixture". Semantics unknown (likely keeps vertical/horizontal animation direction coherent or syncs axis duration); preserve only.
- **Vertical-to-horizontal apps** (§5.6): per-app list or per-profile `vertical_to_horizontal`; when set, plain vertical wheel is treated as horizontal for that app/profile. Not the same as Shift conversion (works without Shift). Model: applies both directions; horizontal smoothing may or may not gate it — verify.
- Shift + physical horizontal wheel: no conversion needed; horizontal axis; Shift preserved.
- Shift + touchpad two-finger horizontal/vertical: touchpad axis handled by input source (horizontal smoothing + touchpad smoothing); not Shift conversion.

### 6.3 Zoom (`smooth_zoom`, `zoom_invert`, `zoom_sensitivity`)

- **`smooth_zoom`** (bool; default/live false; global + profile): Advanced › Direction › **Smooth zoom**; copy "Apply smoothing to Ctrl+Wheel zoom in design apps" / "为设计软件中的 Ctrl+滚轮缩放应用平滑效果". Docs: dedicated Ctrl+Wheel zoom smoothing (off by default). CH 1.2.0 introduced smooth zoom settings UI + ZoomEmitter (Windows first via `PostMessageW`+`MK_CONTROL`; CH 1.25/1.26.1 "inject Ctrl+Wheel zoom via SendInput instead of PostMessageW"); CH 1.32 "gate tauri zoom on isolated platform modifier", "keep zoom pulses on legacy emitters"; CH 1.34 turned zoom smoothing off by default. CH 1.26.1 "preserve profile zoom animation easing"; "apply profile zoom settings".
- **`zoom_invert`** (bool; default/live false; global + profile): **Invert zoom direction** — "Scroll up to zoom out".
- **`zoom_sensitivity`** (number 0.25–4 step 0.25, default 1.0; global + profile): **Zoom sensitivity** — "Scale Ctrl+Wheel zoom speed". UI slider exists only in the profile editor (global value editable only via config; default used when no profile).
- **Semantics (per latest SEO prose; conflicts with current `routing.rs`):**
  - Ctrl passthrough **on** (`modifier_passthrough.ctrl:true`) → raw Ctrl+Wheel (native zoom), regardless of `smooth_zoom`.
  - Ctrl passthrough **off** + `smooth_zoom` **off** → Ctrl+Wheel is smoothed as regular vertical scrolling **with Ctrl preserved** ("regular Ctrl + wheel smoothing"). `routing.rs` instead passes it raw (`ZoomDisabled`); this is an unresolved divergence — verify native behavior.
  - Ctrl passthrough **off** + `smooth_zoom` **on** → dedicated smooth zoom: isolated Ctrl+Wheel drives zoom; output is emitted/injected as Ctrl+Wheel (`SendInput`; clear synthesized modifiers after partial batches per CH 1.38); `zoom_invert` flips sign ("Scroll up to zoom out"); `zoom_sensitivity` scales zoom speed (effective profile value else global, 0.25–4×); profile zoom animation easing preserved (CH 1.26.1); "keep zoom pulses on legacy emitters" (CH 1.32).
  - Ctrl must be the **isolated** modifier: Ctrl+Shift / Ctrl+Alt do not take the dedicated zoom path (CH 1.32 "gate tauri zoom on isolated platform modifier"); model passes them raw; verify.
  - Ctrl passthrough on + smooth zoom on → passthrough wins (raw); exact Ctrl+Shift/Alt handling unverified.
  - `wheel_output_mode: Raw`: SEO says Raw "usually bypasses smoothing"; model passes Ctrl+Wheel raw (ZoomDisabled) — unverified; decide/test whether smooth zoom survives Raw.
  - `zoom_invert` sign convention: "Scroll up to zoom out"; match native wheel sign (A/B wasm uses delta −120 for a down notch) — verify in real apps.
  - Quick-scroll modifier `ctrl` collides with zoom: precedence undefined; model prioritizes zoom/passthrough over quick. Define and test.
- In design apps, `Ctrl+Wheel` is usually zoom; in browsers it's page zoom; SmoothScroll only smooths when `smooth_zoom` is on.

### 6.4 Quick / precise scroll

UI: three controls in Advanced › Advanced scroll: **Precise scroll multiplier** (`precise_scroll_multiplier`, 0.05–1 step 0.05, default 0.35, trailing `0.35x`), **Quick scroll multiplier** (`quick_scroll_multiplier`, 1–10 step 0.1, default 2.5, trailing `2.5x`), **Quick scroll modifier** (`quick_scroll_modifier`: `none` default, `ctrl`, `alt`, `shift`, `ctrl_alt`). Copy:
- Precise: "Speed factor when holding the precision modifier" / "按住精细修饰键时的速度倍率"
- Quick: "Speed factor when holding the quick-scroll modifier" / "按住快速修饰键时的速度倍率"
- Modifier: "Modifier key held to apply the quick-scroll multiplier" / "按住以应用快速滚动倍率的修饰键"

**What is known vs unknown:**
- **Quick scroll:** hold the modifier selected by `quick_scroll_modifier` while wheel-scrolling → apply `quick_scroll_multiplier` as a speed factor. `none` disables quick. `ctrl_alt` = both Ctrl and Alt held. Supported modifiers: Ctrl, Alt, Shift, Ctrl+Alt. No per-profile override, no keyboard/global-hotkey invocation.
- **Precise scroll — trigger unknown:** UI copy says "Speed factor when holding the precision modifier" / "按住精细修饰键时的速度倍率", but **no setting, label, doc, changelog, landing page, or WASM input names or describes the precision modifier key**. `routing.rs` currently hardcodes **Alt (alone)** = precision; this is an assumption, and it collides with `modifier_passthrough.alt` and `quick_scroll_modifier="alt"`. Decide the key and surface it in UI/docs; do not treat Alt as artifact-backed.
- **"Speed factor" ambiguous:** whether the multiplier scales target travel/distance (step), velocity, or both is not defined. `routing.rs` folds it into `speed_scale` (target travel); verify with engine probe/native tests. Multipliers are global only (not per-profile).
- **Precedence undefined:** overlaps — Ctrl (zoom / Ctrl passthrough), Alt (Alt passthrough / presumed precision), Shift (Shift conversion), Ctrl+Alt (both); quick-modifier=Shift + ConvertToHorizontal; quick=Alt + precise; quick=Ctrl + zoom. Current `routing.rs` order: Ctrl/Alt passthrough → zoom → Shift conversion → quick → precise (Alt), with quick checked before precise and Ctrl/Alt combos swallowed by passthrough/zoom; that is a design proposal, not evidence.
- **Evidence gap:** `precise_scroll_multiplier` / `quick_scroll_multiplier` / `quick_scroll_modifier` are absent from the bundled changelog (1.37–1.41), landing docs, and SEO pages; they appear only in the v1.41 bundle UI/store/config (likely 1.39 "engine tuning" or a branch feature). `quick_scroll_mult` in early naming = `quick_scroll_multiplier`; there is no `precise_scroll_modifier` setting.
- **Recommended:** expose the precision modifier choice in UI (default Alt if product agrees), document precedence, and test with engine; add cheatsheet/help hints.

### 6.5 Touchpad

- Detection: `get_input_source()` → `Wheel` | `HighResWheel` | `Touchpad`; event `input-source-changed` updates the Devices card ("Detected: …"); classification by OS precision-touchpad marker + delta magnitude evidence (CH 1.34 "classify touchpads by OS marker and delta-magnitude evidence"; CH 1.13 "improve touchpad detection and remove duplicate settings"). Also used for high-res classification.
- `touchpad_smoothing_enabled` (bool; default conflict: docs On vs core/live false): when false → pass raw / "use native touchpad behavior" (CH 1.32; UI copy: "Turn off to use the application's native touchpad behavior."). When true → scale raw pixel deltas and smooth on touchpad axis (axes independent; two-finger horizontal uses horizontal smoothing? — touchpad horizontal events are likely smoothed when touchpad smoothing on regardless of `horizontal_smoothness`; verify).
- `touchpad_pixel_multiplier` (0.5–3.0 step 0.1, default 1.0): scales raw pixel deltas from the touchpad.
- `touchpad_acceleration_factor` (0–3.0 step 0.1, default 1.0): "Boost large flicks. 0 disables acceleration."; original spec intended engine-side acceleration for touchpad deltas, but the native rewrite has no consumer — the UI control, persisted field and locale strings were removed; old configs are migrated once at startup (legacy key dropped, unknown/future fields preserved).
- Touchpad events are pixel deltas (not wheel notches); step size (`step_size_px`) should not multiply touchpad pixel travel (raw pixel deltas pass through with multiplier) — [?]; verify engine. Touchpad source does not produce wheel-notch output; likely direct pixel scroll injection; verify emitter behavior for touchpad vs wheel.

### 6.6 High-resolution wheels, screen span, caps, coast brake

- **High-res wheel**: input source `HighResWheel` (fine-grained deltas, e.g. Logitech/razer free-spin mice sending fractional/sub-120 deltas; classification by delta magnitude). Controls: `high_res_soft_knee_boost` (0–4 step 0.1, default 0.0; "Keep micro-movements 1:1 while smoothly boosting fast flicks on high-resolution mice"), `high_res_grab_grace_ms` (0–1000 step 25, default 0; "Drain residual coast tail cleanly when lifting off a high-resolution wheel"), `high_res_threshold` (device profiles only, default 30; schema/compat only — ignored by WASM and native engine). Verified engine behavior: a high-res-only velocity estimator drives soft-knee factor `1+min(boost,4)·v/(v+800)`; flick is disabled; Adaptive starts directly in Physics; when pending travel >300 units and the quiet timer exceeds grace, the queue is replaced by a fresh 300-unit fast drain (legacy/cadence `ExponentialOut` T100 tail5; physics/adaptive fresh ramp/exp/linear state). Exact formulas and 104 row-exact vectors are in `docs/evidence/oracle-vector-report.md` and `docs/research/engine-v3.md` §8.5.
- **Screen-span normalization** (`screen_span_scale`, default/live false): "Scale scroll step distance proportionally to display height"; verified WASM factor `clamp(monitor_height/1080, 0.85, 1.35)` applied to target distance after high-res soft knee; uses monitor height of foreground window's monitor. Global only.
- **Max output speed cap** (`max_speed_px_s`, default null = Unlimited; when enabled default 4800, range 600–24000): "Cap peak smoothed scroll speed and decelerate smoothly above the ceiling". Applies at output/emitter stage; engine decelerates smoothly above ceiling rather than hard clip.
- **Coast brake on reversal** (`coast_brake_on_reversal`, default/live false; global + profile): "Stop active coasting momentum cleanly when reversing wheel direction after a brief pause". When reversing direction after a brief pause, active coasting inertia is cleared rather than continuing; absent this, reversal behavior is handled by engine easing (CH 1.41 "cancel opposing tail on reversal and preserve ease-out"; 1.40/1.41 changes in engine). Exact pause threshold/curve = engine.
- Other motion fields (engine scope, listed for completeness): `step_size_px` (distance per notch), `animation_time_ms` (total settle duration), `animation_time_enabled` (false → instant), `acceleration_max` (× cap for velocity build-up), `max_velocity` (max speed units), `tail_to_head_ratio` (ease-out sharpness), `animation_easing`/`easing_mode` (ExponentialOut/CubicOut/QuinticOut/Linear/Pulse; Physics/Adaptive override), `respect_reduce_motion`.

### 6.7 Game mode, Windows/UWP auto-disable, force-enable, reduce motion, exclusions — summary

| Input context | Behavior | Evidence |
|---|---|---|
| Foreground = known game and `game_mode_enabled` | Pause smoothing; raw wheel to game; status "Active — smooth scrolling paused"; revalidated on wheel input (CH 1.28.4); anti-cheat friendly (no injection); raw notches/weapon wheels preserved | `GM`, live `game_mode_enabled:true`, `docs` FAQ, CH 1.28.4/1.32 "limit game mode to known games" |
| Foreground = built-in Windows/UWP app with native smooth scroll and `auto_disable_windows_apps` | Pause smoothing; raw wheel; resumes when switching away | `settings.auto_disable_windows_apps.*`, `docs` FAQ (Notepad, Settings, Photos, Calculator, Microsoft Store), CLAUDE/CH "UWP force-enable" |
| `force_enable_all_apps` true | Overrides auto-disable; smooth in Windows native apps; elevated windows still raw; some WinUI surfaces may ignore synthetic wheel | `settings.force_enable_all.*`, `docs` FAQ; live true |
| Target elevated (admin/UAC) | Pass raw; no injection into elevated windows unless SmoothScroll itself elevated | `docs` FAQ; `routing.rs` |
| `respect_reduce_motion`: Auto / Always / Never | Always → instant; Auto → follow OS reduce-motion (Windows "Show animations"/SPI_GETCLIENTAREAANIMATION); Never → always smooth. UI status line shows OS setting (Auto status from `get_reduce_motion_status` + `reduce-motion-changed`). Applies to live smoothing, Physics/Adaptive preview (jumps to end), and A/B playback. | `settings.reduce_motion.*`, `S:8360-8388`, `S:6340-6348`, `I:13021` |
| `enabled:false` / tray / hotkey | Pass raw (unless device forced) | `routing.rs`, UI master switch |
| Excluded/Disabled app | Pass raw (tray toggle, app profile Disabled) | `app_profiles.description`, tray, `docs` FAQ |
| Own windows (Settings, tray panel) | Never smooth | `routing.rs` |
| A/B compare / preview | Simulated only; never emits; unaffected by safety mode (A/B) except respects reduce-motion for playback; preview merges profile over global | `S:6322-6367`, `S:6340-6348`, `S:6571-6694` |

### 6.8 Wheel output modes, engine timing, compositor pacing, V3 precision

- **`wheel_output_mode`** (enum, default `SmoothPulses`, live `SmoothPulses`): "Wheel compatibility" / 滚轮兼容性.
  - `SmoothPulses` — **Smooth pulses** / 平滑脉冲: default; smooth eased output emitted as sub-notch pulses (fractional wheel units / semantic wheel pulses); the only mode compatible with V3 motion. Landing: "Each wheel notch is eased into smooth 120 Hz pulses".
  - `PreserveWholeNotches` — **Preserve whole wheel steps** / 保留整格滚轮步进: emits whole wheel steps ("whole 120-unit wheel steps instead of sub-notch pulses", landing) for DAWs (e.g. REAPER) and CAD tools that expect whole notches; compatibility output; V3 inactive. CH 1.32 "preserve whole wheel notches"; CH 1.34 discrete-wheel apps route here.
  - `Raw` — **Native/raw** / 原生/原始: untouched/native wheel ticks; "usually bypasses smoothing" (SEO); V3 inactive. Compatibility escape hatch. Docs are hedged; exact handling of Ctrl+zoom/Shift/V2H/quick under Raw is undefined (model lets zoom/Shift/V2H through Raw; passes Raw before discrete).
  - Per-profile override (`ScrollProfile.wheel_output_mode`); non-SmoothPulses disables V3 panel in global UI and profile editor; incompatible notice shown globally. `discrete_wheel_apps` forces whole-notch (discrete) route; see §5.2/§5.6.
- **`engine_timing`** (`"windows"` | `"legacy"`; default `"windows"` per CH 1.34 "default window timing scheduler with legacy kill-switch"; live `"windows"`): no UI. `"windows"` = Windows window-timing scheduler ("default window timing scheduler", "exactly-conservative window payout model", "reset scroll axes when the timing scheduler changes", "60fps GPU motion"/"engine tuning" 1.39); `"legacy"` = legacy scheduler kill-switch and forces V3 inactive (`motion_v3.incompatible`). A/B wasm forces `windows`. **WASM probe:** `engine_timing:"legacy"` makes pulses coarse 12-px quantum even with `precision:"unit"` and changes totals (e.g. step 144: total −132 vs −144; settle ~108 ms vs ~225 ms).
- **`compositor_pacing`** (default false [CL "optional"; core], live true; Windows-only UI): compositor/VSync-aware pacing with automatic legacy timer fallback; saved choice takes effect after restart (saved vs `startup_requested`), can be overridden by launch environment (`environment_override`, env name backend-only); worker status `legacy` / `compositor-aware` / `legacy-fallback` / `initializing` / `unknown`; switch disabled while safety mode on or unsupported/env-overridden; change applies after quit/reopen. Not modeled in A/B wasm.
- **`suspend_v3_motion`** safety mode: forces Legacy everywhere including profiles; Pulse→QuinticOut; pacing returns to legacy timer after restart; A/B still simulates. **WASM:** `suspend_v3_motion:true` + Pulse → legacy coarse train (QuinticOut fallback), total −144 at step 144 (9 pulses) vs Pulse.
- **`motion_options.precision`** (`legacy`/`unit`/`twelve`; default `legacy`, live `unit`): "Output precision". **WASM observations (step 144):** `unit` = fine variable pulses (delta −15 → −18 px total); `legacy` and `twelve` = coarse pulses quantized to a **fixed 12-px quantum** in the A/B core (delta −15 → −24 px overshoot; step 120 also emitted multiples of 12: −24, −12, −24, …; step 240: −48, −36, −24, …); `legacy` ≡ `twelve` in A/B. The labels say "12 units"/"V3 (12)" but the measured quantum is 12 px independent of `step_size_px` — the rewrite must define whether its quantum is 12 wheel units, 12 px, or proportional, and reconcile with the copy. Precision is independent of the mode selector: Pulse + `precision:"legacy"` runs V3 with coarse pulses; the reset-button condition treats `precision`/reversal/cadence as V3 options even when derived mode = legacy, so "precision != legacy opts into V3" may hold for output while easing-mode derivation still says legacy — **verify engine semantics**.
- **Flick momentum / reversal / cadence / physics / adaptive:** V3 options; see §3.4 and engine research. **WASM observations:** `cancel_on_reversal` made no observable difference in tested Pulse/legacy/coast scenarios (pending native verification; CH 1.41 "cancel opposing tail on reversal and preserve ease-out"); `coast_brake_on_reversal:true` stops motion at reversal (at 180 ms in the probe) and drops the immediate opposing notch, unlike base which flips tail + emits; `tail_to_head_ratio` affects ExponentialOut and Pulse, not Cubic/Quintic/Linear in the probe; Physics and Adaptive rolling outputs differ from Pulse/Legacy (~−13069 vs −7024 for 12 notches @50 ms); Adaptive starts Pulse-like then Physics-like; `flick_momentum`/`detent_cadence` not isolated in A/B probes. A/B wasm does **not** model `wheel_output_mode`, `compositor_pacing`, `animation_time_enabled`, high-res, touchpad, quick/precise, zoom, or process/monitor/modifier routing — it is a motion-core simulation only.

### 6.9 Edge scroll (not exposed; evidence-free semantics)

- Fields only: `edge_scroll_enabled` (live false), `edge_scroll_zone_px` (live 40), `edge_scroll_max_notches_per_sec` (live 5.0), `edge_scroll_modifier_required` (live false), `edge_scroll_modifier` (live `"Alt"`). Present in live settings + core wasm settings string list.
- **Zero UI, zero i18n, zero JS references, zero docs/landing/changelog mentions; absent from A/B wasm and current `routing.rs`.** Any behavior is inference from names only: when enabled, holding the cursor within `edge_scroll_zone_px` of a screen edge (which edge(s)? axis? up at top/down at bottom?) would auto-scroll continuously, capped at `edge_scroll_max_notches_per_sec`, optionally requiring `edge_scroll_modifier` (e.g. Alt) to be held. Ramp, direction, edge set, injection path, interactions with smoothing/output/quick/precise/reverse/V3/pass-through routes are all unknown.
- **Decision for rewrite:** treat as reserved/backend-only schema; always persist/round-trip the five fields; do not implement or claim behavior without native recon / product decision. Do not expose UI unless a spec is written from scratch and accepted.

### 6.10 Changelog evidence trail (input-related; bundled v1.41)

| Version | Entries relevant to input/UI |
|---|---|
| 1.41.0 | cancel opposing tail on reversal and preserve ease-out; publish owner issue announcements to app |
| 1.40.0 | redesign macOS/Linux apps, simplify presets, and fix Windows reboot hook |
| 1.39.0 | adaptive layout, 60fps GPU motion, engine tuning, and unlock fix (#18) |
| 1.38.0 | Windows opt-in Pulse/Physics/Adaptive + adjustable wheel precision + A/B preview; optional compositor-aware pacing + safety switch; keep saved Physics choice when enabling Adaptive; release synthesized modifiers after partial Windows input batch; tray Quit exits directly |
| 1.37.x | footer link columns; update UI resizable/DPI-aware; harden core/FFI/Windows CFG/settings export; lazy views/locale bundles; pause hidden foreground polling |
| 1.36.0 | monitor priority explanation + monitor badges; scope per-app profile assignments to a monitor; resolve app-monitor binding against cursor window monitor |
| 1.35.x | route non-Windows wheel events through `route_wheel_event`; re-check macOS permission per retry; log/retry mouse hook install failures; hotkey_error on import/debounced saves |
| 1.34.0 | turn horizontal-wheel and zoom smoothing off by default on update; route discrete-wheel apps like REAPER to whole-notch output; classify touchpads by OS marker + delta-magnitude evidence; default window timing scheduler with legacy kill-switch; add exactly-conservative window payout model; add engine timing switch and discrete-wheel app settings; reset scroll axes when timing scheduler changes |
| 1.33.1 | restore browser scroll behavior |
| 1.32.0 | preserve whole wheel notches; expose/define/migrate semantic wheel policies + events; emit semantic wheel pulses; add explicit Shift+Wheel conversion and wheel compatibility modes; preserve Ctrl, Shift, Alt, physical horizontal wheel semantics while smoothing; use native touchpad behavior when touchpad smoothing disabled; preserve browser scroll behavior; optimize semantic wheel dispatch/discrete controls; revalidate horizontal owner; gate tauri zoom on isolated platform modifier; keep zoom pulses on legacy emitters; apply reverse direction to shift conversion; capture wheel modifiers at event boundary |
| 1.31.0 | track animation window owner; expose root window under cursor; full scroll sequence reset; enable animation time by default; scope unbounded instant output to Windows; cancel stale animation before emission; reset animation owner on new window input; batch oversized instant wheel output; preserve instant accelerated distance |
| 1.29.0 | pass raw wheel events through over discrete controls |
| 1.28.x | target horizontal wheel at child window; scroll horizontally while holding shift; inject native shifted wheel for horizontal scroll; preserve browser shift wheel smoothing; revalidate game mode on wheel input |
| 1.26.x | inject Ctrl+Wheel zoom via SendInput instead of PostMessageW; apply profile zoom settings; preserve profile zoom animation easing; drain registered profile horizontal scroll; profile picker in tray |
| 1.15.0 | auto-fit tray panel width; allow panel grow to 480px |
| 1.13.0 | remove Start minimized, Excluded Apps, Open Log from tray panel |
| 1.14.0 | per-monitor profiles + UWP force-enable; hide stats tab |
| 1.2.0 | smooth zoom settings UI; ZoomEmitter; ZoomAxis routing |
| 0.1.0 | native WM_MOUSEHWHEEL smoothing; Shift+wheel→horizontal gated by shift_key_horizontal; reverse toggle both axes; SendInput emitter; 60fps modifier sampler + 120fps engine thread; Ctrl+Alt+S RegisterHotKey |

---

## 7. Backend command surface (frontend → Tauri IPC)

**IPC mechanics** (`I:10654-10656`, `I:12965-13029`): all app commands go through `P(cmd, args) = window.__TAURI_INTERNALS__.invoke(cmd, args)`; `Ke` is the single API object (54 methods) exported to chunks; 3 extra custom commands are invoked directly: `resize_tray_panel` (`T:560`), `resize_for_update` (`I:13270`), `restore_window_size` (`I:13301`). **Argument keys are camelCase** as shown; responses are Promises. `get_settings`/`save_settings` use the full `Settings` object (§2). Events use Tauri `plugin:event|listen` / `unlisten` with target `{kind:"Any"}`; seven app events are consumed (§7.2). For a native rewrite these command names are only a frontend contract — if the rewrite keeps the React UI, they must be implemented/shimmed; if the rewrite ships a native UI, the **behaviors** are the requirement. No v1.41 backend source exists in this repo; shapes below are consumed-field evidence, not Rust signatures.

### 7.1 Custom commands (57 total; 49 invoked, 8 unused)

#### Lifecycle / settings / language / logs / trust

| Command | Wrapper (`Ke.`) | Args | Response consumed | Callers |
|---|---|---|---|---|
| `get_enabled` | `getEnabled` | — | `boolean` | Settings master fallback (`S:5709`); Tray (`T:534`, direct `P`) |
| `set_enabled` | `setEnabled` | `{enabled: boolean}` | ignored (reject → revert/error) | master switch (`S:5147`, `S:5727`), Tray (`T:587`) |
| `get_settings` | `getSettings` | — | full Settings object | store `load()` (`I:13498,13526`), bootstrap (`I:13791`), save-failure refetch |
| `get_default_settings` | `getDefaultSettings` | — | default Settings object | store `load()` (`I:13521,13526`); reset buttons/selectors |
| `save_settings` | `saveSettings` | `{settings: Settings}` | `{hotkey_error?: string} \| null`; rejects on failure; write-lock errors match `/write.?lock/i` | debounced store save (`I:13490`), `saveNow` (`I:13568`), backup import (`B:140`) |
| `get_settings_load_status` | `getSettingsLoadStatus` | — | `{write_locked: boolean, error_kind?: string, backup_path?: string}`; `error_kind` prefix `"UnsupportedSchema"` → future schema | `B:67-74` |
| `reset_corrupt_settings` | `resetCorruptSettings` | `{resetToDefaults: boolean}` (wrapper default `true`) | same SettingsLoadStatus shape; store reloaded after | `B:80-94` (buttons call `N(!0)` reset / `N(!1)` keep) |
| `export_settings` | `exportSettings` | — | `string` path (falsy = cancel); backend native Save dialog | `B:106-114` |
| `change_language` | `changeLanguage` | `{lang: string}` | ignored | sidebar/more language select (`S:4608,5333`); backup import (`B:149`) |
| `app_version` | `appVersion` | — | version string (e.g. `"1.41.0"`) | About, sidebar version, What's New (cached helper in `S:409-435`) |
| `open_log_dir` | `openLogDir` | — | ignored; reject → toast `errors.open_logs_failed` | `Ab:210-213` |
| `is_trusted_device` | `isTrustedDevice` | — | `boolean` (cached once; false on error) | sidebar BMC hide (`S:4591`), forced-update skip (`I:13257`); `Sm`/`Sm()` helper |
| `ping` | `ping` | — | ignored | **unused** |

#### Motion / pacing / input source / reduce motion

| Command | Wrapper | Args | Response consumed | Callers |
|---|---|---|---|---|
| `get_motion_pacing_status` | `getMotionPacingStatus` | — | `{supported: boolean, worker: "legacy"\|"compositor-aware"\|"legacy-fallback"\|"initializing"\|string, environment_override: boolean, startup_requested: boolean}` | pacing strip (`S:6876`, mount/focus/refresh), Windows only |
| `get_reduce_motion_status` | `getReduceMotionStatus` | — | `boolean` (OS reduce motion on) | Behavior status line (`BH:133-134`); updated by event |
| `get_input_source` | `getInputSource` | — | `"Wheel"\|"HighResWheel"\|"Touchpad"` | Touchpad detected row (`TP:30-31`); updated by event |
| `get_platform_status` | `getPlatformStatus` | — | `PlatformStatus` (§7.3) | boot accessibility on Linux (`I:13226`), PermissionGate Linux refresh (`PG:153-158`) |
| `accessibility_status` | `accessibilityStatus` | — | `boolean` | boot probe on Windows/macOS (`I:13233`), PermissionGate polling (`PG:112,133`) |
| `accessibility_request_prompt` | `accessibilityRequestPrompt` | — | ignored/boolean | PermissionGate primary button (`PG:127-130`) |
| `retry_hook_install` | `retryHookInstall` | — | PlatformStatus (Linux path) | PermissionGate "Check again"/Linux retry (`PG:145-160,181-184`) — **unexercised on Windows in v1.41**; hook retry on Windows must map to accessibility_status/retry_hook_install as appropriate |
| `setup_linux_udev_permissions` | `setupLinuxUdevPermissions` | — | `{ok: boolean, status: PlatformStatus, pkexec_missing?: boolean, cancelled?: boolean, message?: string}` | Linux PermissionGate (`PG:174-199`) — not needed Windows |

#### Hotkey / autostart / onboarding

| Command | Wrapper | Args | Response consumed | Callers |
|---|---|---|---|---|
| `set_hotkey_enabled` | `setHotkeyEnabled` | `{enabled: boolean}` | ignored (reject → revert + toast) | Behavior (`BH:156`) |
| `set_hotkey_accelerator` | `setHotkeyAccelerator` | `{accelerator: string}` e.g. `"Ctrl+Alt+S"` (Win token `"Win"`; mods order Ctrl, Alt, Shift, Win; key A–Z/0–9/F1–F24) | ignored (reject → revert + toast) | Behavior (`BH:166`) |
| `set_autostart` | `setAutostart` | `{enabled: boolean}` | ignored (reject → revert + toast) | Behavior (`BH:148`) |
| `get_autostart` | `getAutostart` | — | unknown | **unused** (state read from `settings.start_with_os`) |
| `apply_onboarding_preset` | `applyOnboardingPreset` | `{useCase: "Reader"\|"Coder"\|"Designer"\|"General", feel: "Glide"\|"Balanced"\|"Snappy"}` | ignored; on success store reloads | Onboarding finish/just-smooth (`O:97,70`); backend applies preset + sets `onboarding_completed_at` |
| `skip_onboarding` | `skipOnboarding` | — | ignored | Onboarding Skip (`O:109`), auto-skip gate (`S:8708`) |
| `reset_onboarding` | `resetOnboarding` | — | ignored | About "Re-run setup wizard" (`Ab:220`) — clears completion |

#### Profiles & assignments

| Command | Wrapper | Args | Response consumed | Callers |
|---|---|---|---|---|
| `create_profile` | `createProfile` | `{name: string}` | full `ScrollProfile` (with generated `id`) | create dialog (`S:7319`), suggestion auto-create (`S:7411-7415`); store appends |
| `update_profile` | `updateProfile` | `{profile: ScrollProfile}` (full object incl. `id`) | ignored | profile editor save (`P:148`? via store `I:13594`), suggestion auto-update (`S:7420`) |
| `delete_profile` | `deleteProfile` | `{profileId: string}` | ignored | profile delete (`I:13602-13608`, `P:611`) |
| `assign_app_profile` | `assignAppProfile` | `{processName: string, profileId: string, deviceName: string\|null, friendlyName: string\|null}` always all 4 keys; `profileId="__disabled__"` = disable; `deviceName=null` → app-level | ignored (reject → toast) | app rows/assign dialog/tray (store `I:13610-13637`, `S:7624`, `T:219`) |
| `unassign_app_profile` | `unassignAppProfile` | `{processName: string, deviceName: string\|null}` | ignored | app row remove/tray default (`I:13638-13672`, `S:7663`, `T:333`) |
| `suggest_profile_for_app` | `suggestProfileForApp` | `{name: string}` | `null` or `{category: string, category_label: string, preset: {kind: "Disabled"} \| {kind: string, data: Partial<ScrollProfile>}}`; suppressed when `category === "Unknown"` | assign dialog (`S:7405-7458`) |
| `list_profiles` | `listProfiles` | — | unknown | **unused** (profiles come from settings) |

#### Enumeration: processes, monitors, input devices, game

| Command | Wrapper | Args | Response consumed | Callers |
|---|---|---|---|---|
| `list_running_processes` | `listRunningProcesses` | — | `[{pid: number, name: string, window_title: string}]` | assign dialog (`S:7340-7345`), game mode? (via catalog/running merge) |
| `list_monitors` | `listMonitors` | — | `[{device_name: string, friendly_name: string, rect: {left, right, top, bottom}}]` (other fields unused) | MonitorProfiles (`MP:33`), assign dialog (`S:7352`) |
| `list_input_devices` | `listInputDevices` | — | `[{id: string, name: string, transport: string}]` (`id` = device key, lowercased) | Device profiles (`D:91`) |
| `get_game_mode_status` | `getGameModeStatus` | — | `boolean` (game-mode pause active; treated truthy; shape should be bool) | Game mode status (`GM:103`) |
| `get_game_catalog` | `getGameCatalog` | — | `[{exe_name: string, display_name?: string\|null}]` | Game mode picker (`GM:162-175`) |
| `get_known_game_icons` | `getKnownGameIcons` | `{names: string[]}` (chunks of 24) | `{[exe_name]: base64Png}` (rendered as `data:image/png;base64,…`) | Game mode chips (`GM:112-126,146-160,315-323`) |
| `add_known_game` | `addKnownGame` | `{name: string}` | ignored (reject → toast; no settings patch on reject) | Game mode add (`GM:176-187`) |
| `remove_known_game` | `removeKnownGame` | `{name: string}` | ignored | Game mode remove (`GM:189-198`) |

#### Tray / window / navigation / quit / announcements

| Command | Wrapper | Args | Response consumed | Callers |
|---|---|---|---|---|
| `get_foreground_app_context` | `getForegroundAppContext` | — | `null` or `{process_name: string, suggested_category: "Browser"\|"Ide"\|"Office"\|"Pdf"\|"Terminal"\|"Chat"\|"Media"\|"Game"\|"Unknown", suggested_category_label: string, current_profile_id?: string\|null, is_excluded: boolean, app_icon_base64?: string\|null}` | Tray panel polling every 2 s while visible (`T:142,162`), tray wrapper |
| `get_announcement` | `getAnnouncement` | — | `null` or `{id: string, title: string, body?: string\|null, url?: string}`; `url` opened only if `https://` | AnnouncementBanner hook (`AN:492-541`) |
| `dismiss_announcement` | `dismissAnnouncement` | `{id: string}` | ignored; errors swallowed | `AN:534-540` |
| `show_main_window` | `showMainWindow` | — | ignored | Tray Open Settings (`T:592-595`), boot on update available (`I:13253`) |
| `close_tray_panel` | `closeTrayPanel` (wrapper unused; direct `P`) | — | ignored | Tray Open Settings (`T:594`) |
| `quit_app` | `quitApp` | — | ignored | Tray Quit (`T:597`), forced update Quit (`FU:22-24`) |
| `resize_tray_panel` (**extra**, direct `P`) | — | `{width: number, height: number}` physical px (`round(css * dpr)`); ignore height `< 50`; skip unchanged | ignored; errors swallowed | Tray `ResizeObserver` (`T:547-580`) |
| `open_tray_panel` | `openTrayPanel` | — | ignored | **unused** (panel opened by backend tray click) |
| `navigate_to` | `navigateTo` | `{section: string}` | ignored | **unused** (runtime nav via `navigate-to` event) |
| `resize_for_update` (**extra**, direct `P`) | — | — | ignored | boot state `update-required` (`I:13270`) — enlarge window for forced-update modal |
| `restore_window_size` (**extra**, direct `P`) | — | — | ignored | forced-update Skip (`I:13301`) / update skipped |
| `get_daily_stats` | `getDailyStats` | — | unknown (not consumed) | **unused** — stats UI hidden (§4.7) |
| `add_excluded_app` | `addExcludedApp` | `{name: string}` | unknown | **unused** legacy |
| `remove_excluded_app` | `removeExcludedApp` | `{name: string}` | unknown | **unused** legacy |

**Unused command summary (8):** `ping`, `add_excluded_app`, `remove_excluded_app`, `get_autostart`, `open_tray_panel`, `navigate_to`, `list_profiles`, `get_daily_stats`. (Wrappers `close_tray_panel`, `navigate_to`, `open_tray_panel`, etc.; `close_tray_panel` command itself is invoked directly by TrayPanel.) Keep command names only if reusing the existing React frontend; a native UI can expose the same behaviors via internal APIs.

### 7.2 Plugin commands actually invoked (6)

| Plugin command | Args | Response / usage | Callers |
|---|---|---|---|
| `plugin:event\|listen` | `{event: string, target: {kind: "Any"}, handler: number(callback id)}` | event id; wrapped in async unlisten | `Jl` helper (`I:10692-10702`) for 7 events |
| `plugin:event\|unlisten` | `{event: string, eventId: number}` | ignored | cleanup of every listener (`I:10688-10691`) |
| `plugin:updater\|check` | `{}` | `null` or Update `{rid, available, currentVersion, version, date, body, rawJson}`; consumed: `currentVersion`, `version`, `body`; `Cm(timeoutMs)` maps to `{state:"available", update, currentVersion, newVersion}` / `{state:"up-to-date"}` / `{state:"error", message}` (5 s timeout at boot, no timeout in About) | boot update check (`I:13250`), About Check now (`Ab:54`) |
| `plugin:updater\|download_and_install` | `{onEvent: Channel, rid: number}` | progress events `Started {contentLength}`, `Progress {chunkLength}` (cumulative), `Finished` → `{downloaded, total, done}` | About install (`Ab:66`), Forced update (`FU:9`) |
| `plugin:process\|restart` | — | ignored | About Restart now (`Ab:190`), forced update auto-restart (`FU:14`) |
| `plugin:shell\|open` | `{path: string}` (`with` undefined) | ignored; only `https://` URLs opened | External links: announcement URL, release notes (`AN:100-102`, `WN:139`), homepage/author, BMC/VietQR/QR zoom |

Bundled but **never invoked**: `plugin:window|*` (72 method strings; only `metadata.currentWindow.label` read), `plugin:image|*`, `plugin:updater|download`, `plugin:updater|install`, `plugin:event|emit`/`emit_to`, `plugin:resources|close` (Tauri API library surface). No dialog plugin is bundled — file dialogs for export are backend-side (`export_settings`), import uses hidden `<input type=file>`.

### 7.3 Backend → frontend events (7) and response shapes

| Event | Payload consumed | Listeners | Semantics / notes |
|---|---|---|---|
| `settings-changed` | full `Settings` object → `setAll(payload)` | Settings (`S:8722-8725`), TrayPanel (`T:177-179`, `T:538-540`) | Backend persisted/cross-window settings change (tray profile selection, import, autostart sync, native menu). **Must carry complete Settings**, not partial. Avoid echo loops. |
| `enabled-changed` | `boolean` (`!!payload`; event object has `.payload`) | Settings (`S:5716-5719` local toggle, `S:8713-8717` store `setEnabledFromEvent`), TrayPanel (`T:535-537`) | Global enable toggled by tray/backend/hotkey. TrayPanel/Settings also write via `set_enabled`; backend should emit when changed elsewhere. |
| `navigate-to` | `string`; `Ki(payload)` maps only `"excluded-apps"` → `"apps"` (all else ignored) | Settings (`S:8730-8734`) | Ask main window to switch tab. **Bug:** only `"excluded-apps"` works; send `"excluded-apps"` or fix mapping. |
| `language-changed` | language code string; applied only if in `zd` and differs from current i18n language; does **not** update store | `I:13797-13802` (boot listener) | Language changed outside Settings; loads locale bundle and switches i18n. |
| `reduce-motion-changed` | `boolean` | BehaviorSection (`BH:136-139`) | OS reduce-motion preference changed. |
| `game-mode-changed` | `boolean` (payload assigned directly; truthiness) | GameModeSection (`GM:106-108`) | Game-mode active/paused state changed (game entered/left foreground, or mode toggled). |
| `input-source-changed` | `"Wheel"\|"HighResWheel"\|"Touchpad"` | TouchpadSection (`TP:33-35`) | Detected input source changed. |

Also DOM/window events (not Tauri): `whatsnew:open` (About → Show release notes; opens What's New), `window.focus`, `document.visibilitychange`, `storage`? (localStorage for What's New only), MediaQuery `prefers-reduced-motion`, Battery API events.

**Response shapes (consumed fields)** — full definitions in `.research/spec/notes/backend-api.md` §6.3:
- `PlatformStatus`: `{accessible: boolean, uinput_ok: boolean, evdev_input_ok: boolean, in_input_group: boolean, udev_rule_present: boolean, flatpak?: boolean, is_flatpak?: boolean, session_type: "wayland"\|"x11"\|"unknown", details?: string, error_message?: string}`.
- `SettingsLoadStatus`: `{write_locked: boolean, error_kind?: string, backup_path?: string}`.
- `MotionPacingStatus`: `{supported: boolean, worker: string, environment_override: boolean, startup_requested: boolean}`.
- `ForegroundAppContext`: §7.1.
- `ProfileSuggestion`: §7.1; `Monitor`: `{device_name, friendly_name, rect:{left,right,top,bottom}}`; `RunningProcess`: `{pid, name, window_title}`; `InputDevice`: `{id, name, transport}`; `GameCatalogItem`: `{exe_name, display_name?}`; `KnownGameIcons`: `Record<exe_name, base64Png>`; `Announcement`: `{id, title, body?, url?}`; `PlatformStatus`; `Update`: `{rid, available, currentVersion, version, date, body, rawJson}`.

### 7.4 Boot / window routing and lifecycle (behaviors to reproduce)

- Windows labels: `"tray-panel"` → render tray panel only (skip accessibility/update checks); all other windows → main app flow.
- Main boot order: window label → accessibility probe (`accessibility_status` on Windows/macOS; `get_platform_status` on Linux; error = granted) → if not granted `PermissionGate` → update check (`plugin:updater|check`, 5 s timeout; error/timeout = no update) + trusted-device probe in parallel → if available: `show_main_window`, `resize_for_update`, forced-update modal (skip only if trusted → `restore_window_size` → continue) → Settings page (sidebar etc.) + onboarding gating + What's New + announcement banner + cheatsheet.
- Tray panel window: no accessibility/update; hydrates settings via store; theme applied; auto-resize via `resize_tray_panel`; title/brand "SmoothScroll".
- Window behaviors (documented/backend): close main window hides to tray; tray Quit/forced-update Quit exits process; single instance; tray icon click map (§4.1); autostart; global hotkey; theme (Light/System/Dark; follow OS when System via `matchMedia`, re-evaluate on change); high-DPI (tray panel physical px, forced-update DPI-aware); always-on-top unknown.
- App shell titles/tabs: §3.1. No native menu; no custom chrome; min window size unknown (not in frontend; Tauri config absent).

---

## 8. Acceptance checklist for the native rewrite

Each item is testable on a Windows 10/11 machine with the live config (or a fresh profile). "P0" = must pass for personal daily use; "P1" = parity for this user; "P2" = polish/nice-to-have; "P3" = optional. Engine numeric parity (easing/physics/pacing curves) is covered by engine tests; this checklist covers product/UI/behavior.

### 8.1 Launch, tray, hotkey, lifecycle

- [ ] P0 Fresh launch without settings file creates schema-3 defaults and shows onboarding (see §4.4 gate) and What's New in a sane order; no crash/blank window.
- [ ] P0 Launching with live settings.json loads all fields unchanged (no data loss, unknown keys preserved); `enabled`, `language`, `theme`, V3 Pulse/Fine, `compositor_pacing` honored.
- [ ] P0 Tray icon appears; single left-click toggles global smoothing ON↔OFF; Settings window, tray panel and mobile-style header show synced state immediately; toggle persists.
- [ ] P0 Double left-click tray opens/focuses Settings without toggling state; right-click opens compact tray panel anchored above taskbar; single-click toggle is debounced from double-click.
- [ ] P0 Closing Settings window hides to tray and keeps smoothing active; Quit (tray panel or forced update) exits the process directly; relaunching does not create a second tray icon/instance.
- [ ] P0 Global hotkey `Ctrl+Alt+S` toggles smoothing from any app (including fullscreen/browser); toggling reflects in tray/Settings; changing hotkey via recorder re-registers; disabling hotkey unregisters; failed registration reverts UI and toasts.
- [ ] P1 Autostart toggle registers/unregisters login launch; `start_minimized:true` starts hidden in tray, `false` opens Settings; failure reverts + toast.
- [ ] P1 Tray panel: header status dot/ON-OFF; foreground app row with icon/name and per-app disable toggle; profile pill+popover (Default, Disable, profiles); master Smooth Scrolling switch; Open Settings closes panel + opens main window; Quit; polling every 2 s only while visible; auto-fit size in physical px; theme matches setting; announcement variant opens Settings for "View details".
- [ ] P1 `show_tray_icon_state` honored (icon distinct active vs paused) or documented as unsupported; tray tooltip sensible.
- [ ] P2 What's New auto-opens once per new app version (localStorage `ss.whatsnew.lastSeenVersion`); About → Show release notes re-opens; v1.41 notes show Added/Fixed; release link opens GitHub tag.
- [ ] P2 Announcement banner (Settings top + tray) shows backend item, dismiss persists via `dismiss_announcement` + `dismissed_announcement_id`, re-fetch on focus; `https://` link opens externally; non-https ignored.
- [ ] P3 Forced update flow: startup check timeout 5 s; if available show main window + resized forced modal; download progress; auto restart; Quit; trusted-only Skip restores window; untrusted cannot skip.

### 8.2 Settings persistence, backup, write-lock

- [ ] P0 All §2 fields round-trip; defaults from `get_default_settings`; reset buttons restore defaults per control; presets/onboarding/profile edits persist; hotkey errors returned as soft `{hotkey_error}` do not lose settings.
- [ ] P0 Save debounce ≈350 ms; `saveNow` immediate for preset apply / native-app cleanup; rapid edits don't let stale saves win; failure toast + revert/refetch; cross-window `settings-changed` applies full settings.
- [ ] P1 Canonical process keys: strip `.exe`, trim/collapse whitespace, lowercase for `app_profiles`, `app_monitor_profiles`, `vertical_to_horizontal_apps`, lookups (game mode too); no duplicate keys differing by `.exe`/case; display names still readable.
- [ ] P1 Write-lock: future schema (`UnsupportedSchema*`) and corrupt file pause saves; Settings shows lock card with reason; corrupt file backed up with `backup_path`; Import disabled and rejected while locked; Export still allowed; "Reset to defaults & unlock" (confirm) and "Keep current & unlock" work; success/failure toasts; unlock writes schema 3.
- [ ] P1 Export: native Save dialog, full settings JSON written, path toast; cancel silent; failure toast.
- [ ] P1 Import: hidden file input; parse + require the 7 keys; native confirm overwrite; replace (not merge) semantics; missing fields defaulted; language switch applies; invalid file error; save error; hotkey error toast; write-lock error mapping.
- [ ] P1 Toggling `auto_disable_windows_apps` off removes `__disabled__` app bindings for the six auto-disabled executables and saves immediately; no other app bindings touched.
- [ ] P2 Unknown/newer fields preserved on save; `settings_schema_version` forced to 3; numbers sanitized/clamped as engine expects; list dedup; canonicalization.

### 8.3 Settings UI parity (labels, layout, controls)

- [ ] P0 7 tabs render: Scroll, Advanced, Devices, Apps, Game mode, Behavior, About; sidebar groups Tuning (Scroll, Advanced, Devices) and Rules & System (Apps, Game mode, Behavior, About); labels/titles/descriptions exactly per §3.1 (en; zh where translated).
- [ ] P0 Scroll tab: master card (`SmoothScroll`, tagline on/off, switch), 9-preset grid (labels/descriptions/values per §5.3; selected by exact 4-field match), Custom + "Adjust in Advanced" link, Reverse direction; battery hint only when low + unplugged.
- [ ] P0 Advanced tab: three cards in order — Advanced scroll (14 controls in §3.3.1 order, exact ranges/steps/trailing/feel words/reset buttons), Animation (Smooth easing, Easing curve, preview, V3 sub-box, physics/adaptive preview), Direction (6 controls in §3.3.3 order).
- [ ] P0 Easing curve options/labels/disabled state in Physics/Adaptive; Pulse label differentiates Windows vs cross-platform; preview animates.
- [ ] P1 Devices tab: Precision touchpad card (Detected source emoji/label; enable; pixel multiplier 0.5–3/0.1; acceleration 0–3/0.1; disabled sliders when off; reset buttons); Per-device profiles card (refresh, loading/error/empty, connected/disconnected rows, mode select, speed 0.2–4, step 10–500, reverse select, remove); Monitor profiles card (hidden when no monitors; dimensions; select Global/profiles).
- [ ] P1 Apps tab: wide layout left assignments + right profiles/monitor; Assign App dialog (profile select incl. Disabled, monitor select only if >1 monitors with `(WxH)` labels, running process list + filter + manual entry + suggestion card); rows with profile select/V2H toggle/remove; profile editor (all fields, V3 panel, A/B, preview, name validation, apply preset confirm, save/delete confirm, in-use block); counts/badges.
- [ ] P1 Game mode tab: switch, status row, chips with icons/remove, combobox search/add from catalog + freeform Enter, duplicate rejection, loading/empty texts, Unix copy variants.
- [ ] P1 Behavior tab: rows in order; Force/auto-disable only on Windows; hotkey recorder behavior; autostart label per OS; start minimized; Reduce Motion select + OS status; failure toasts.
- [ ] P1 About tab: version, author, homepage, updates check/install/restart states, release notes, logs folder, re-run wizard; Support card BMC + bank QR; Backup card.
- [ ] P2 Keyboard shortcuts sheet (`?` or `Ctrl+/`; Esc closes; ignores inputs; rows per §3.10 incl. hardcoded Ctrl Alt S limitation).
- [ ] P2 Announcement banner at top of every tab; theme 3-way sync (System follows OS); 14-language dropdown + runtime switch; version label; BMC hidden when trusted (sidebar/More; Support card still shows).
- [ ] P2 Mobile/narrow layout: header with ON/OFF pill, bottom 4 tabs + More sheet containing Devices/Game mode/About + theme/language/BMC/version; no clipped controls; 44px targets on touch.
- [ ] P2 Deep links: decide and test (`?section=` and/or `navigate-to`); if keeping v1.41 behavior, only `excluded-apps`→Apps; recommended: support all 7 tab ids + alias, and tray Open Settings optionally targets a tab/current.
- [ ] P2 No Stats tab rendered (matches v1.41); stats backend may still write `stats.json`.

### 8.4 Engine V3 area (Pulse/Physics/Adaptive)

- [ ] P0 Derived mode logic: adaptive > physics > (animation_easing && easing_mode=Pulse) > legacy; live config shows **Pulse** selected with precision Fine (1).
- [ ] P0 Mode change side effects per §3.4.2 (Pulse sets easing Pulse + easing on; Physics sets physics, preserves flick only if set, keeps easing untouched; Adaptive preserves saved physics; Legacy clears physics/adaptive/flick and rewrites Pulse→QuinticOut; precision/reversal/cadence preserved).
- [ ] P0 Precision select values/labels `legacy`/`unit`/`twelve` ↔ Legacy (12)/Fine (1)/V3 (12); default display legacy; persists in `motion_options.precision`.
- [ ] P0 Reversal and cadence: saved booleans; in Physics/Adaptive displayed checked+disabled (not rewritten); Flick checked only when physics/adaptive and saved; disabled otherwise.
- [ ] P1 "Use legacy motion" button visibility condition and resets: `motion_options:{}`, Pulse→QuinticOut, and clears `compositor_pacing` in global Animation card (not in profile editor); label/zh correct.
- [ ] P0 Incompatible notice/gating: global disabled iff `engine_timing==="legacy"` or `animation_time_enabled:false` or (wheel_output_mode non-null and != SmoothPulses); notice shown; controls disabled; Reset button still shown when V3 options set; profile editor disabled iff profile wheel_output_mode != SmoothPulses; non-Windows only swaps description (decide whether to actually disable; recommend disable V3 + hide pacing/A-B).
- [ ] P1 Safety mode: switch writes `suspend_v3_motion`; active status text; all V3 motion falls back to Legacy incl. app/monitor profiles; Pulse→QuinticOut; saved preferences retained; pacing switch disabled; pacing reverts to legacy timer after restart; A/B still runs.
- [ ] P0 Compositor pacing: Windows-only row; switch writes `compositor_pacing`; disabled when suspended/unsupported/env override; status strip worker labels (legacy/compositor-aware/legacy-fallback/initializing/unknown); Refresh button; env override note; restart-required note when `(pacing && !suspended) !== startup_requested`; status refetched on focus/mount; failure → Unavailable + notes hidden; actual pacing worker behavior verified (compositor-aware vs legacy fallback; restart applies).
- [ ] P1 A/B comparison: collapsed by default; Windows only (global + profile editor); side A default legacy, side B default current non-legacy else adaptive; scenario default rolling, options/order; include_advanced default false; Play/Reset; metrics first output/settle/net units formatting ("—" when null); error text; 16-row preview + 96px shared scale; simulation at 120 Hz max 960 steps; scripts single/flick/reversal/rolling; two independent engines; no backend calls; no persistence; playback respects Reduce Motion; reset on setting/scenario change; profile editor uses unsaved state and merges `motion_options` correctly (decide `Ti` quirk fix).
- [ ] P2 Physics/Adaptive preview pane: appears only for physics/adaptive; collapsible; live engine scrolls 240px lorem pane; respects settings/profile; no emit.
- [ ] P2 `motion_v3.*` zh translation: decision recorded; if translating, all 50 keys incl. mode/demo/worker/safety/A-B; fix stale `reversal_desc`; if not, ensure English fallback matches v1.41.

### 8.5 Profiles, routing, exclusions, special app lists

- [ ] P0 Route precedence: app+monitor > app > monitor > global; tests for each combination; app Disabled beats monitor/global; app-monitor Disabled beats app; unknown profile falls through; monitor binding matched by foreground/cursor window monitor; multi-monitor switching picks correct profile.
- [ ] P0 Assign/unassign commands & UI: app-level and monitor-scoped; `selected monitor = All monitors` → app-level; removing monitor binding; profile delete blocked when assigned (or unassigns? — match UI: block + message); unknown profile label.
- [ ] P0 Exclusions: app Disabled → raw pass-through everywhere (tray toggle, Apps list, profile); tray current-app switch ON clears app binding; legacy `excluded_apps` honored like Disabled; excluded app does not receive smoothing even with profile assigned.
- [ ] P0 Game mode: 28 defaults + user additions; case/`.exe`/path-insensitive matching; when known game foreground → raw wheel; status row + events; adding via catalog/freeform + remove; duplicates rejected; removing default allowed; game mode global only; game mode wins over profile/force-enable (document device-forced behavior).
- [ ] P0 Windows auto-disable + force-enable: auto-disable pauses in Notepad/Settings/Photos/Calculator/Microsoft Store/etc. and resumes on switching away; Force Smooth overrides; elevated windows still raw; WinUI apps may ignore synthetic events; cleanup when auto-disable toggled off.
- [ ] P1 Device profiles: list input devices via VIID:PID; connected/disconnected rows; mode Global/Force enabled/Bypass (raw); speed multiplier ±0.01→inherit; step size; reverse; removal; unexposed fields persist; device override applies to matching mouse only, across apps; Force enabled overrides global disable/exclusions/auto-disable/Disabled profile (not elevated/own window; game-mode decision).
- [ ] P1 V2H apps: toggle per app (hidden for monitor rows/Disabled); canonical list; converts plain vertical wheel to horizontal for that app; profile `vertical_to_horizontal`; direction/invert behavior; test in an app that ignores Shift+Wheel.
- [ ] P1 Presets: exact 4-field values; profile apply-preset confirmation overwrites only 4 fields; onboarding mapping; Custom detection; no V3 changes on preset apply.
- [ ] P2 Discrete-wheel apps: config list routes matching apps (e.g. REAPER) to whole-notch output; canonical match; no UI; verify against engine/emitter.
- [ ] P2 Suggestion flow: typed/selected app name yields category suggestion; Use creates `"<Category> (auto)"` profile with preset data and assigns; Disabled suggestion assigns `__disabled__`; category Unknown suppressed.
- [ ] P2 Migration/sync: existing live config with empty profiles/app maps unaffected; importing backup with canonical/alias keys dedups; settings-changed from tray syncs both windows.

### 8.6 Input semantics (Windows end-to-end)

- [ ] P0 Plain vertical wheel: smooth movement per settings (step/animation/accel/velocity/easing); 120 Hz (or configured pacing); no double-scroll; reverse direction flips both axes; adjust step then anim time independently.
- [ ] P0 Ctrl+Wheel: `modifier_passthrough.ctrl:true` → raw native zoom regardless of `smooth_zoom`; ctrl passthrough off + `smooth_zoom:false` → decide & test documented behavior (SEO: smoothed Ctrl+Wheel with Ctrl preserved) vs `routing.rs` raw pass-through; ctrl passthrough off + `smooth_zoom:true` → dedicated smooth zoom with `zoom_invert`/`zoom_sensitivity`, emitted as Ctrl+Wheel; Ctrl+Shift/Ctrl+Alt → raw/verify; test browser page zoom + design app zoom; synthesized Ctrl released cleanly (CH 1.38).
- [ ] P0 Alt+Wheel: `modifier_passthrough.alt:true` → raw (Alt menu/shortcut preserved; onboarding Coder/Designer); `alt:false` → document/test actual behavior (precision modifier key not evidenced; `routing.rs` assumes Alt alone; quick=Alt precedence; Alt+Shift). Verify precision trigger with engine/native owner before acceptance.
- [ ] P0 Shift+Wheel: `ConvertToHorizontal` → horizontal scroll in browser/editor; `Preserve` → smoothed vertical with Shift preserved; reverse + horizontal invert apply to converted axis; physical horizontal/tilt wheel smoothed only when `horizontal_smoothness:true`, raw when false; invert horizontal flips.
- [ ] P0 Quick/precise: configure quick modifier (each of ctrl/alt/shift/ctrl_alt) + multipliers; holding it scales travel (quick) vs default; holding Alt alone scales to precise factor; `none` disables quick; no accidental zoom/passthrough; combos behave (verify precedence).
- [ ] P0 Touchpad: source detected `Touchpad`; smoothing off → native app touchpad behavior (raw); smoothing on → pixel multiplier & acceleration applied; horizontal two-finger; no wheel-notch artifacts; source label updates.
- [ ] P1 High-res wheel: source detected HighResWheel; micro deltas 1:1; fast flicks boosted by soft-knee; stop grace drains tail cleanly; device threshold override if set.
- [ ] P1 Screen-span: same step travels proportionally on 1080p vs 4K/vertical monitor (factor per model); per-monitor height; disabled → identical step.
- [ ] P1 Max speed cap: enabled (e.g., 4800 px/s) caps peak speed and decelerates smoothly above ceiling; Unlimited → no cap; reset to 4800 on enable.
- [ ] P1 Coast brake: fast scroll then reverse after brief pause with coast brake on → stops cleanly; off → engine's normal reversal behavior; compare with V3 reversal (cancel_on_reversal / opposing tail cancel CH 1.41).
- [ ] P0 Reduce Motion: Auto follows Windows "Show animations"/reduce motion (status line ON/OFF, event updates); Always → instant scrolling; Never → always smooth; also affects preview/A-B playback.
- [ ] P0 Wheel output modes: SmoothPulses (smooth fractional pulses; V3 works); PreserveWholeNotches (smooth whole-step output; V3 disabled + incompatible notice); Raw (unmodified native wheel; no smoothing); test apps that reject fractional deltas; Switch modes and verify reset of axes/timing state.
- [ ] P1 Engine timing/pacing: default window scheduler; `engine_timing:"legacy"` kill-switch falls back + V3 disabled; compositor-aware pacing active worker reported, fallback to legacy timer when unavailable, restart applies; env override note; 60fps/120Hz behavior verified.
- [ ] P1 Game mode / auto-disable / force-enable / elevated / own-window: §8.5 tests plus: wheel over Settings/tray never captured; elevated app gets raw; game raw; UWP auto-disabled vs force-enabled.
- [ ] P2 Edge scroll: verify inert (since UI/config hidden) or implement per engine if product decides; never accidentally auto-scroll when disabled.
- [ ] P2 Direction sync/legacy: if implemented, verify vertical/horizontal sync; otherwise preserve field and ignore.

### 8.7 Onboarding, i18n, and accessibility

- [ ] P0 Onboarding intro: 3 paths; Just smooth applies General+Balanced preset + pinned overrides and completes; Skip completes; guided: Step 1 use case → Step 2 feel → Step 3 preview → Finish applies mapped preset + pinned overrides + Coder/Designer modifier passthrough; sets `onboarding_completed_at`; wizard not shown again.
- [ ] P1 Onboarding gate: fresh defaults → shown; existing customized settings with null completion → auto-skip; re-run setup wizard: decide whether to always show (recommended) vs v1.41 auto-skip quirk; document behavior. Ensure onboarding + What's New don't stack awkwardly.
- [ ] P1 All major labels exact en + zh (§3); zh V3 translation decision; 14 locales load + switch + fallback; `language-changed` event; no hardcoded English outside i18n except brand names/proper nouns/units (note `SmoothScroll`, `Ctrl` etc.).
- [ ] P2 Accessibility: switches/buttons have aria-labels; `role=status` for battery/announcements/pacing; focus-visible rings; Tab/Arrow/Space/Esc; dialog focus management; 44px targets on mobile; reduced-motion CSS.

### 8.8 About / updates / permission / logs / stats

- [ ] P1 About: version from app_version; author GitHub link; homepage link; Check now states; Update available + Install now progress + Restart now; errors; Show release notes; Open log folder (failure toast); Re-run setup wizard.
- [ ] P1 Logs written under `%APPDATA%\SmoothScroll\SmoothScroll\config\logs\softscroll.YYYY-MM-DD`; open folder works; log rotation/retention reasonable; hook install failures logged/retried (CH 1.35.1).
- [ ] P1 Windows hook health/accessibility: if `accessibility_status()` false, gate appears with Windows-appropriate copy (rewrite should fix macOS copy/polling bug) and a working retry/check-now; recovery without restart; elevated admin straightforward.
- [ ] P2 Stats: `stats.json` written with date, total distance, notches, active time, app distances, profile switches, peak velocity; day rollover resets; decide canonical app keys + peak-velocity unit; no Stats tab required.
- [ ] P3 Support card: BMC link + fallback QR; bank QR dialog; copy/QR errors; legacy copy keys unused.
- [ ] P3 Linux/macOS permission flows out of scope for personal Windows; keep UI hidden/conditional if implementing cross-platform later.

### 8.9 Explicit non-goals / legacy (do not block acceptance)

- [ ] Stats tab UI, `get_daily_stats`, reset stats (hidden in v1.41).
- [ ] `excluded_apps` UI / `add_excluded_app`/`remove_excluded_app` commands (legacy); `open_tray_panel`, `navigate_to`, `list_profiles`, `ping` (dead wrappers).
- [ ] `preserve_wheel_shortcuts` i18n-only setting; `active_profile`, `direction_sync_enabled`, `show_tray_icon_state` UI (backend-only/legacy).
- [ ] Edge scroll UI; modifier passthrough UI (unless product adds it to fix the Coder/Designer dead-end).
- [ ] Linux udev/pkexec flow, forced-update trusted-device semantics (reproduce if porting those platforms; not personal Windows blockers).
- [ ] Tray panel legacy keys (start with Windows, start minimized, excluded apps, logs, manage profiles, current_app.*).
- [ ] Landing "six presets"/"touchpad default on"/"smart defaults pick presets" claims (stale or contradicted by v1.41 bundle).

---

## Appendix A — Conflict & ambiguity register (and recommended resolutions)

| # | Conflict / ambiguity | Evidence | Recommendation |
|---|---|---|---|
| A1 | **Engine V3 controls are not a mode field**: derived from `motion_options.adaptive/physics` + `easing_mode==Pulse` + `animation_easing`; no `motion_v3_mode` key | `S:6134-6142`, `S:6770-6782`; `core` models same | Implement derived mode exactly; never persist a `motion_v3_mode`; document in settings schema |
| A2 | **V3 zh translations missing**: 48/50 `motion_v3.*` are English; `reversal_desc` zh stale; live `language:"zh"` shows English V3 area | `app-zh.json`, live config, `engine-v3.md` §7 | Translate V3 keys (fix stale reversal text) or explicitly keep English; add i18n test |
| A3 | **Global vs profile V3 gating differs**: global disabled also on `engine_timing=legacy`/`animation_time_enabled=false`; profile editor only `wheel_output_mode !== SmoothPulses`; `null`/`undefined` behave differently; non-Windows never disabled | `S:7053-7056`, `P:317-322` | Unify gating: disable V3 on non-Windows and whenever effective route is not Windows+SmoothPulses+animation-time; apply same conditions in profile editor |
| A4 | **Forced-on reversal/cadence vs saved booleans**: switches show checked+disabled in Physics/Adaptive without writing true; A/B `include_advanced` sends saved values | `S:6727-6750`, `S:6160-6165` | Define engine contract: Physics/Adaptive always behave as if true; UI forced on. A/B include_advanced should simulate effective values (true) or document saved-value behavior |
| A5 | **"Legacy" mode preserves precision/reversal/cadence**: reset button stays; `precision:"unit"/"twelve"` may opt into V3 while mode says legacy; copy says "12 units explicitly opts into V3" | `S:6757-6769`, `S:6779-6781` | Pin down with engine: does precision != legacy activate V3 output under Legacy mode? Make mode/precision semantics consistent; if not, clear non-legacy options when choosing Legacy |
| A6 | **`compositor_pacing` lifecycle**: requires restart; restart-required note suppressed when status fetch fails; safety mode can trigger restart note; env override name unknown | `S:6866-6948`, `I:12970` | Backend expose env var name + startup_requested semantics; show notes whenever effective != startup (incl. fetch fallback); test safety mode + restart |
| A7 | **A/B preview assumptions**: metrics are simulated 120 Hz raw outputs; `net_units` unnormalized sum; `settleMs` may be null; visual 96px/16 rows; not native hooks; `include_advanced` only motion_options; profile `Ti` merge drops global motion_options; `as()` forces Windows/SmoothPulses | `S:6146-6203,6204-6570`, `S:6143-6145` | Keep A/B as pure simulation; fix `Ti` merge (inherit global motion_options when profile missing? or default {}); label metrics as simulated; test values |
| A8 | **`modifier_passthrough` has no UI** but onboarding sets ctrl+alt true for Coder/Designer; default false/false; SEO says ctrl on = raw, ctrl off = smoothed with Ctrl preserved / smooth zoom adds dedicated handling; `routing.rs` passes Ctrl+wheel raw when smooth_zoom off; Alt semantics only inferred; `clear_inertia_on_press` no evidence | `O:31-44`, live, `routing.rs`, `SEO`, `input-semantics.md` §3 | Expose Ctrl/Alt passthrough (+ clear inertia) toggles, or make smooth_zoom override; verify ctrl off + smooth_zoom off behavior; define Alt passthrough/clear-inertia; add UX path to undo onboarding change |
| A9 | **Precision-scroll modifier key is unknown** (UI says only "the precision modifier"); `routing.rs` hardcodes Alt — no artifact support; quick modifier may also be Alt; quick/precise not in changelog/docs/WASM; precedence undefined; "speed factor" travel vs velocity ambiguous | `routing.rs`, `A:297-383`, `input-semantics.md` §10 | Choose and expose the precision modifier (default Alt if agreed); define precedence (passthrough/zoom/Shift/quick/precise) and what the multiplier scales; add UI hints + tests |
| A10 | **Quick/precise settings absent from changelog/docs**; names (`quick_scroll_multiplier` vs prompt's `quick_scroll_mult`) | `A`, live, `I:13689-13698` | Keep exact field names; add to rewrite docs; treat as 1.39 "engine tuning" feature |
| A11 | **`wheel_output_mode` semantics under-specified**: SmoothPulses (smooth sub-notch pulses) vs PreserveWholeNotches (whole 120-unit steps for DAWs/CAD) vs Raw (untouched native ticks, "usually bypasses smoothing"); how V2H/Shift/zoom/quick interact with Raw; discrete-wheel apps override; fractional accumulator policy | `A:172-198`, `SEO`, `LAND`, CH 1.29/1.32/1.34, `input-semantics.md` §2 | Engine/emitter spec must define; test in apps that reject fractional wheel deltas; write matrix; decide Raw exceptions |
| A12 | **Edge scroll config-only and evidence-free**: fields live but no UI/i18n/JS/CL/docs, absent from A/B wasm and routing; only names hint at auto-scroll near screen edges; semantics/edges/ramp/rate/injection unknown | live, core, grep, `input-semantics.md` §11 | Preserve/round-trip only; no UI; do not implement/claim behavior without native recon or product decision |
| A13 | **Game mode scope/precedence**: global only; 28 defaults; device-force vs game mode; auto-disable vs game mode; `game-mode-changed` bool vs object; add/remove duplication with settings | `GM`, live, `routing.rs`, `I:13663` | Game mode wins over app/profile/force-enable; decide device-force (recommend game wins for anti-cheat); define event payload bool; single source of truth for known list |
| A14 | **Exclusions legacy vs app_profiles Disabled**: no Excluded Apps UI; `excluded_apps` live [] but `excluded.*`/`tray.excluded_apps` keys remain; `excluded.dialog.*` reused by assign dialog | `S:7316-7607`, live | Exclusions = Disabled profile binding; honor legacy `excluded_apps` as Disabled; keep `excluded-apps` deep-link alias (or fix) |
| A15 | **Monitor profiles priority copy**: en monitor description omits app-priority; zh adds "应用配置文件始终优先"; `app_profiles.description` states full order | `monitor_profiles.description`, `app_profiles.description` | Implement app-monitor > app > monitor > global; fix en copy for consistency |
| A16 | **`motion_v3` "description_cross_platform"** is the only translated V3 key and only shown off-Windows; non-Windows V3 panel not disabled | `S:6759`, `S:6792` | Disable V3 off-Windows or explicitly mark unsupported; avoid "compatibility" state confusion |
| A17 | **Touchpad default conflict**: landing says On; core/live/UI initial state false | `docs`, `core`, live | Confirm from Tauri `get_default_settings`; likely false; update docs |
| A18 | **`force_enable_all_apps` default**: docs/core false, live true (user) | live, `docs` | Keep default false; preserve live true |
| A19 | **Start with OS default**: docs/core false, live true; start minimized true | live, core, docs | defaults false/true; preserve user values |
| A20 | **Preset count**: 9 rendered vs landing "six presets"/profile "three"; CH 1.40 "simplify presets" not reflected | `S:5548-5567`, `docs`, CH 1.40 | Ship 9 for v1.41 parity; update docs or intentionally simplify (if simplify, keep onboarding 3 + all 9 reachable? decide) |
| A21 | **Onboarding use case doesn't pick preset**; "smart defaults" overstated; re-run auto-skips unless values are Default | `O:31-46`, `S:8698-8712` | Recommended: keep feel→preset + use case modifier rule; make reset_onboarding always show wizard; optionally map Reader/Coder/Designer to reading/snappy/design (needs product call) |
| A22 | **What's New dismissal / localStorage**: only current version section rendered; force-opened dismissal doesn't update lastSeen; onboarding can stack | `W:73-130`, `S:8908-8915` | Keep version-only notes; maybe mark seen on any explicit dismiss (or keep parity); sequence modals |
| A23 | **Tray click map backend-only**, debounce unknown; always-on-top unknown; `show_tray_icon_state` no UI; tray announcement "View details" opens Settings not URL; `open_tray_panel` unused | `docs`, `T`, CH | Implement click map with debounce; document; fix or keep "View details" behavior (recommend open URL in both variants or label "Open Settings"); topmost verify on Windows |
| A24 | **`navigate-to`/`?section=` only handles `excluded-apps`**; all other tab ids ignored; `navigate_to` command unused; tray Open Settings passes no tab | `S:8664-8671,8730-8734` | Fix mapping to accept all tab ids + alias; optionally pass target from tray/menu |
| A25 | **Windows permission gate copy/polling**: uses macOS Accessibility instructions; no auto-poll on Windows; `retry_hook_install` only Linux path; semantics of Windows `accessibility_status` unknown | `PG`, `I:13221-13244` | Define Windows hook-health status + Windows copy + working check/retry; test hook failure/recovery |
| A26 | **Stats hidden / unit conflict**: `stats.json` written with mixed-case app keys; peak_velocity unit ambiguous; no reset command; Stats tab i18n leftover | `I:13026`, live stats, `core stats.rs` | Decide: keep stats writer (canonical keys, px/s or notches/s) with no UI; or drop; avoid mixed keying |
| A27 | **Backup**: import only validates 7 keys (no schema); overwrite not merge; native `window.confirm`; hidden file input; write-lock regex `/write.?lock/i`; export is backend file dialog | `B`, `I` | Keep 7-key guard + add schema check/warning; use explicit dialog if redesigning; ensure replace semantics + language switch + hotkey handling; test write-lock |
| A28 | **`is_trusted_device` semantics unknown** (hides BMC, permits forced-update skip) | `I:13032-13054`, `Ab`, `FU` | Define backend policy or disable both effects in personal build; document |
| A29 | **Auto-updater not available/needed?** For personal build, updater plugin may be omitted; forced update would block if backend reports update | `I:13087-13140`, `FU` | If shipping personal build without update server, return up-to-date; keep About flow graceful; forced-update path optional |
| A30 | **Routing order is a design proposal**: `routing.rs` is rewrite scaffold, not v1.41 backend; pass-through precedence (own window, elevated, device bypass/force, global off, game mode, auto-disable, force-enable, exclusions, Disabled profile, Raw, discrete, touchpad/horizontal off, reduce motion) is undocumented beyond app-on-monitor > app > monitor > global; game mode vs device force, Raw vs discrete, Alt precision, screen-span clamp, high-res threshold all need engine/native verification | `routing.rs`, §5.2/§6, `input-semantics.md` §12/§14 | Build a routing test matrix; validate against WASM oracle (`research/engine/oracle.js`) and Windows end-to-end; freeze order explicitly; update spec |
| A31 | **`direction_sync_enabled`, `active_profile`, `show_tray_icon_state`, `excluded_apps`, `discrete_wheel_apps`, `preserve_wheel_shortcuts`** have no/limited frontend consumers | grep/keymap | Preserve on disk; backend-only behavior; do not expose UI; document legacy |
| A32 | **Landing docs are stale** (v1.36, six presets, tab grouping, touchpad on, "Profile" settings in Scroll tab, etc.) | `docs`, live v1.41 UI | Treat v1.41 bundle + bundled changelog as source of truth; update landing separately |
| A33 | **`core` rewrite defaults** (step 144, anim 220, etc.) are inferred, not verified against Tauri `get_default_settings`; `collect` touchpad/start_with_os/force_enable/compositor_pacing defaults may differ | `core/settings.rs`, live user modifications | Verify defaults against installed v1.41 with a fresh profile (or backend defaults) before freezing; then pin in tests |
| A34 | **Per-app profile editor exposes fields not in v1.41 profile object**? Profile editor fields list matches 22 core fields; `screen_span_scale`, `quick/precise`, `high_res_threshold`, `suspend_v3_motion`, `compositor_pacing` are global-only | `P`, `core` | Keep profile schema 22 fields; global-only fields do not leak into profile |
| A35 | **`game_mode` catalog/running process merge & `get_game_catalog` source** (installed games vs curated list) unknown; custom icons; 28 built-in assets must ship | `GM`, `.research/extracted/assets` | Bundle 28 icons; backend catalog; test custom game add/remove + icon fetch failure |

| A36 | **WASM precision/timing observations vs labels**: A/B core emits fixed 12-px quantum for `legacy`/`twelve` precision and for `engine_timing:"legacy"` (delta −15 → −24 px vs −18 unit; step 144 legacy timing total −132 vs −144); labels say "12 units"/"V3 (12)"; `legacy` ≡ `twelve` in A/B; Pulse + precision legacy = V3 coarse pulses; `cancel_on_reversal` no visible effect in probes; `coast_brake_on_reversal` drops opposing notch | `input-semantics.md` §16; `WASM` | Decide units/quantum semantics and reconcile copy; verify cancel_on_reversal natively; don't infer routing from A/B wasm |
| A37 | **V2H precedence/mechanics undefined**: `vertical_to_horizontal_apps` OR profile `vertical_to_horizontal`; reverse/invert/Shift/quick/horizontal-smoothness interactions; only app-level rows toggle; no changelog entry | `S:7650-7676`, `P:483-489`, live | OR them; apply horizontal_invert + reverse (by analogy to Shift conversion); decide horizontal_smoothness gating; test in apps ignoring Shift+Wheel |
| A38 | **Split source of truth for game list/hotkey/autostart**: frontend calls command and patches settings; `settings-changed` may echo; `get_foreground_app_context.is_excluded` vs app_profiles; tray toggle unassigns app-level binding only (cannot clear legacy `excluded_apps` or monitor binding) | `GM`, `BH`, `T`, `I:13610-13672` | Single writer per concern: command validates/caches and backend persists; frontend patch mirrors; emit full settings; define tray toggle scope (app-level binding; effective disable state should reflect) |
| A39 | **Onboarding backend apply vs frontend preview**: preview `F` does not reset `motion_options`; core helper resets to defaults; onboarding pins ExponentialOut even for Glide/Default/Snappy; `onboarding_completed_at` set backend-side; "Just smooth it" = General+Balanced | `O:31-46`, `core presets.rs`, `I:13023-13024` | Define final onboarding mutations: reset V3 to legacy, set pinned fields, preset fields, modifier passthrough for Coder/Designer, completion timestamp; verify loaded settings equal preview |
| A40 | **`smooth_zoom` when `smooth_zoom=false`**: SEO says regular smoothed Ctrl+wheel with Ctrl preserved; `routing.rs` passes raw; landing docs say Ctrl+Wheel zoom handling is opt-in; Raw + Ctrl zoom unknown | `SEO`, `LAND`, `routing.rs`, `input-semantics.md` §5/§14 | Decide native behavior or verify original; update routing; test Ctrl+wheel in browser + design app with passthrough on/off × smooth_zoom on/off |

## Appendix B — Open questions for lead / engine / Windows testers

1. **Wheel output / emitter semantics**: exact behavior of `SmoothPulses` vs `PreserveWholeNotches` vs `Raw`; fractional accumulator; whole-notch cadence; how `discrete_wheel_apps` selects; whether Raw still smooths zoom/Shift/V2H; synthesized event types (`WM_MOUSEWHEEL` vs `SendInput` vs semantic wheel events).
2. **Modifier semantics from engine/WASM**: does `modifier_passthrough.ctrl/alt` actually gate Ctrl/Alt in v1.41? Is Alt the precision modifier? What happens with Ctrl+Wheel when `smooth_zoom` is off and `modifier_passthrough.ctrl` is off (raw vs smoothed)? What does `clear_inertia_on_press` do exactly?
3. **V3 precision vs mode**: does `precision:"unit"/"twelve"` activate V3 output when derived mode = legacy? Does `cancel_on_reversal`/`detent_cadence` apply under legacy mode? What does backend do on `suspend_v3_motion`?
4. **Default settings**: authoritative Tauri `get_default_settings` values, especially `touchpad_smoothing_enabled`, `start_with_os`, `force_enable_all_apps`, `compositor_pacing`, `tail_to_head_ratio`, `horizontal_smoothness`, `shift_wheel_behavior`, `quick_scroll_modifier`, precision, `edge_scroll_*`, `window` defaults.
5. **Routing precedence confirmation**: does game mode beat device-forced `enabled:true`? Does device force-enable beat game mode? Where do auto-disable and exclusions sit relative to profiles/device force? Does `vertical_to_horizontal` require `horizontal_smoothness`? Does `disable_windows_apps` use a fixed list (six cleanup names) or dynamic detection? Elevated window pass-through on Windows — verified?
6. **A/B expectations**: should include_advanced apply effective forced-on reversal/cadence? Should profile preview inherit global `motion_options`? What precision units does `net_units` represent?
7. **Compositor pacing**: env var name/shape, `startup_requested` semantics, worker values, supported=false conditions, fallback triggers.
8. **Edge scroll**: live feature or dead config? If live, exact trigger/behavior and where configured.
9. **Stats**: peak velocity unit; canonical app key policy; whether to keep writer / add reset.
10. **Trusted device / updater**: policy for personal build; whether to keep forced-update (needs server) or disable; BMC/QR on personal build.
11. **Windows hook health**: meaning of `accessibility_status` on Windows; copy/polling fix; `retry_hook_install` semantics; UAC/elevated behavior.
12. **Tray**: debounce design for single vs double click; right-click toggle vs always-open; hide-on-blur; topmost; `show_tray_icon_state` icon variants; announcement "View details" behavior.
13. **`Ti` merge / profile missing fields**: inherited vs defaults for missing profile fields at runtime, esp. `motion_options`; core overlay semantics; validate against Tauri backend behavior.
14. **Precision modifier key & quick/precise precedence**; **Ctrl+wheel when `smooth_zoom=false`** (SEO smoothed-with-Ctrl-preserved vs `routing.rs` raw); **Alt passthrough/`clear_inertia_on_press`** semantics; **wider pass-through order** (game vs device force; Raw vs discrete; force-enable vs exclusions).
15. **Precision quantum**: A/B wasm's fixed 12-px quantum vs UI '12 units'/'12 wheel units'; Pulse + precision legacy; `cancel_on_reversal` effect; `coast_brake_on_reversal` exact pause threshold (probe: ~180 ms reversal).
16. **REAPER automatic discrete routing**: built-in list/heuristic vs `discrete_wheel_apps` config; precedence over Raw; V3 off; no UI.

## Appendix C — Evidence index & companion notes

- Companion notes (longer tables/quotes): `.research/spec/notes/engine-v3.md` (V3 UI, A/B, 50-key i18n table, code index), `.research/spec/notes/backend-api.md` (57 commands + events + response shapes + dead commands), `.research/spec/notes/screens.md` (boot state machine, tray, onboarding, What's New, forced update, backup, stats, about, permission, game mode, touchpad), `.research/spec/notes/input-semantics.md` (input semantics, WASM A/B probe appendix, changelog index, conflict list), `.research/spec/notes/changelog-1.41.md` (decoded bundled changelog), `.research/spec/notes/landing-docs-excerpt.md` (docs settings reference/FAQ).
- Raw artifacts: `.research/app-en.json`, `.research/app-zh.json`, `.research/spec/i18n-flat.txt`, `.research/spec/pretty/*.pretty.js`, `.research/extracted/assets/*` (incl. 28 game icons, CSS), `.research/shots/`, live `settings.json`/`stats.json`, `landing/lib/i18n/en.json`, `landing/lib/seo/intent-pages.ts`.
- Rewrite-side cross-reference (not authoritative for v1.41): `crates/smoothscroll-core/src/{settings,presets,routing,stats}.rs`, `crates/smoothscroll-core/src/easing.rs`, `research/engine/oracle.js`.
- Repo `CHANGELOG.md` at root is stale (≤1.36.0 + unrelated tail); never use it to infer v1.37–1.41 behavior. `landing/` docs describe ~v1.36 (secondary).
- Counts verified: 603 i18n flat keys; 14 locales; 7 rendered tabs (+ hidden `stats`); 9 presets; 28 default games; 57 custom commands (49 invoked, 8 unused); 6 plugin commands invoked; 7 backend→frontend events; 28 game icon assets; 22 profile fields.
- Sub-analyst closure notes: `api-analyst`, `v3-analyst`, `screens-analyst`, and `input-analyst` all finished; findings are integrated above. Key input-analyst corrections integrated into §5/§6/Appendix A: Ctrl passthrough semantics from latest SEO prose (vs `routing.rs`), Alt=precision is an unverified assumption, precision/timing WASM probe results (12-px quantum), discrete-wheel vs Raw divergence, edge scroll evidence-free, WASM `{}` motion defaults.
