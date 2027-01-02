# Xiaomi / HyperOS scroll feel — research and default tuning

Date: 2026-12-19 (revision 2). Scope: choosing the single built-in scroll feel
after removing the quick-start presets. Research question: what makes Xiaomi's
scrolling feel "silky" while staying "跟手" (attached to the hand, immediate),
and how does that map onto SmoothScroll's wheel-motion parameters?

## TL;DR

- There is no public MIUI/HyperOS scroll-physics spec. The useful evidence is
  the Android baseline (AOSP `OverScroller`) plus Xiaomi's own priorities and
  user reviews: immediate onset, lower damping, quick crisp stop.
- Android-family flings decelerate faster than iOS: AOSP uses a friction spline
  (default friction `0.015`, deceleration rate `ln(0.78)/ln(0.90) ≈ 2.36`) and
  stops sooner, while iOS `UIScrollView` decays at `0.998/ms` (`0.99` fast) and
  keeps gliding. The user's "Apple feels delayed" is consistent with a long
  glide, not with bad tracking (both platforms track 1:1 in contact).
- SmoothScroll's old Mac-like feel (`100 px / 500 ms / Pulse`) was a caricature
  of that long glide: 1 px in the first 160 Hz frame, 50 % at ~194 ms, 90 % at
  ~381 ms, settle at 500 ms.
- **Revision 1** replaced the presets with a Legacy `QuinticOut` + Fine
  `144 px / 190 ms / accel 8` default. It was responsive, but real use still
  felt "一段段" (stepped): the Legacy path starts each new notch as a fresh
  ease-out segment, so a second notch arriving at 50 ms snapped the per-frame
  step from 7 px back up to 29 px.
- **Revision 2 (current default)** uses the **Physics engine + Fine (1 px)**:
  **`144 px / 260 ms / max_velocity 20 / acceleration_max 4`**, with horizontal
  smoothing and compositor pacing on. At 160 Hz one notch is spread over
  **~35 frames with a 7 px maximum step**; a new notch retargets the running
  physics state instead of restarting it, so scrolling through a burst ramps
  smoothly (e.g. 2 notches at 50 ms: 7 → 13 px/frame) with no per-notch reset.
  It reaches 50 % at ~69 ms and 90 % at ~163 ms, settling at ~231 ms.
- **Revision 3 (WeChat pass-through, reverted)**: v3 added a default
  `weixin -> Disabled (pass-through)` binding to work around WeChat's 公众号
  list. Real use showed the list still stepped with native WeChat scrolling and
  the other WeChat pages felt worse than Physics, so v4 removes the binding
  again: WeChat uses the same Physics default as every other app.
  `style_default_version` is now 5 (v0 old presets, v1 Legacy default, v2
  Physics default, v3 pass-through experiment, v4 WeChat revert, v5
  Apple/iOS-style inertial Physics default).

## 1. Evidence on Xiaomi vs iOS momentum

### Platform mechanics (technical, citable)

- **iOS** — `UIScrollView.DecelerationRate.normal = 0.998`, `.fast = 0.99`
  (React Native documents the same values; Android's "normal" equivalent there
  is `0.985`). A larger rate means velocity persists longer; `0.998` per ms has
  a ~500 ms time constant.
- **Android** — `OverScroller`/`SplineOverScroller` uses a friction spline
  (`ViewConfiguration` default scroll friction `0.015`), with
  `DECELERATION_RATE = ln(0.78)/ln(0.90) ≈ 2.36` and an inflexion at 35 % of the
  fling. It ramps quickly and stops sooner than an exponential iOS fling.
  [OverScroller source](https://android.googlesource.com/platform/frameworks/base/+/refs/heads/main/core/java/android/widget/OverScroller.java)
- **Flutter platform adaptations** — "Android reaches speed faster and stops
  more abruptly after longer travel; iOS gains speed gradually, stops less
  abruptly, and is more slippery at slow speeds."
  [Flutter docs](https://docs.flutter.dev/ui/adaptive-responsive/platform-adaptations)
- **INRIA touch-scrolling study** — both platforms track 1:1 while the finger is
  in contact; the differences are in momentum handling (iOS stacks a capped gain
  on repeated flicks, Android adds residual velocity).
  [Paper](https://inria.hal.science/hal-02862506v1/file/touch-scrolling.pdf)

### Xiaomi-specific evidence (reviews/vendor claims, not a spec)

- HyperOS 2 release messaging promises "全面流畅稳定，全方位舒适跟手"
  (smoothness + comfort/attached feel).
  [Sina](https://zhongce.sina.com.cn/iframe/article/view/186962)
- A detailed Xiaomi 15 review says the biggest improvement is 跟手感, including
  "滑动阻尼感" and tap response, and describes it as "指哪打哪"; the author
  notes the comparison is informal and some apps still drop frames.
  [Review](https://cyp0633.com/post/xiaomi-15)
- A HyperOS 2 beta review says gesture damping became noticeably smaller,
  restoring "指哪打哪", with animations starting almost instantly and Android's
  stretch overscroll plus iOS-like spring edges.
  [Zhihu](https://zhuanlan.zhihu.com/p/5752238486)
- Counterpoints: some global reviews find HyperOS animations a bit slow or heavy
  in places, and there are app-specific scroll-speed complaints. HyperOS is
  responsive at onset, not uniformly the smoothest in every benchmark.
  [Xiaomi.eu thread](https://xiaomi.eu/community/threads/sluggish-scroll-speed-in-some-apps-after-hyperos-update.70912)

Takeaway for a **mouse-wheel** smoother: motion should start immediately and
stay continuous while the wheel is moving. Phone overscroll/spring effects do
not map to injected wheel events and were not imitated.

## 2. What SmoothScroll can express

From `docs/research/engine-v3.md` and the oracle vectors:

| Path | Onset | Shape | Behaviour across notches |
|---|---|---|---|
| Legacy (`QuinticOut`, Fine) | immediate: ~23 px first 160 Hz frame | front-loaded ease-out, 20 frames | **each notch adds a new independent ease-out segment** → velocity resets upward on every notch; reads as "一段段" |
| Physics | immediate: ~7 px first 160 Hz frame at T=260 | velocity ramp, plateau, smooth decay; 35 frames | **retargets the existing state** → velocity ramps smoothly across notches, no reset |
| Pulse (`T=260`, Fine) | slow: ~2 px first 160 Hz frame | S-curve; 35 frames | additive segments, but smooth; first frame and 60 Hz steps are larger than Physics |
| Adaptive | Pulse for a single notch; Physics once bursts arrive | Pulse then Physics | single-notch onset stays slow (~2 px); bursts behave like Physics |
| Legacy `ExponentialOut` / `CubicOut` | 34 px / 16 px first 120 Hz frame | very front-loaded / moderate | same per-notch segment reset as Legacy |

`Legacy` here only means the easing-based engine path rather than the
Physics/Adaptive state machine; precision is independent (`precision=unit` gives
`q=1` on every path). The UI labels the mode "Legacy" / "Physics" accordingly.

## 3. Why revision 1 still felt stepped

Measured with the real WASM oracle at 160 Hz, 144 px notch, Fine precision:

| Profile | Frames | First frame | Max step | 25 % | 50 % | 75 % | 90 % | Settle |
|---|---|---|---|---|---|---|---|---|
| Old Mac-like 100/500/15/6 Pulse Fine | 67 | 1 px | — | 125 ms | 194 ms | 283 ms | 381 ms | 500 ms |
| Old built-in default 144/220/20/10 Quintic q12 | 11 | 24 px | 24 px | 13 ms | 31 ms | 58 ms | 88 ms | 225 ms |
| **v1 default** 144/190/20/8 Legacy Quintic Fine | 20 | 23 px | **23 px** | 13 ms | 25 ms | 50 ms | 75 ms | 194 ms |
| **v2 default** 144/260/20/4 **Physics** Fine | **35** | **7 px** | **7 px** | 38 ms | 69 ms | 119 ms | 163 ms | **231 ms** |
| Pulse 144/260/20/8 Fine | 35 | 2 px | 11 px | 44 ms | 69 ms | 100 ms | 144 ms | 263 ms |
| Adaptive 144/240/20/4 Fine | 33 | 2 px | 11 px | 44 ms | 63 ms | 94 ms | 138 ms | 244 ms |
| Physics 144/240/20/4 Fine (snappier alt) | 32 | 8 px | 8 px | 31 ms | 63 ms | 106 ms | 150 ms | 213 ms |

The key difference is not just the single-notch step size — it is what happens
when another notch arrives. Per-frame steps for 2 notches 50 ms apart at 160 Hz:

- v1 Legacy: `23 19 16 15 12 11 9 7 | 29 25 21 18 15 13 11 9 …` — the second
  notch restarts the ease-out and the step jumps from 7 px to 29 px.
- Physics T=260: `7 7 7 7 7 7 7 6 | 7 9 11 11 11 13 12 13 13 13 …` — the
  running state is retargeted; the step only ramps to 13 px, then decays.
- Pulse T=260: `2 2 5 6 7 8 10 10 | 12 12 13 14 14 14 15 15 …` — also smooth,
  but the onset is only 2 px and the 60 Hz profile is less uniform.

Burst totals at 160 Hz (v1 Legacy / v2 Physics / Pulse 260):

| Scenario | Legacy 144/190 | Physics 144/260 am4 | Pulse 144/260 |
|---|---|---|---|
| 2 notches @50 ms | 288 px | 335 px | 288 px |
| 3 notches @33 ms | 640 px | 533 px | 521 px |
| 4 notches @50 ms | 896 px | 1,084 px | 713 px |
| 12 notches @50 ms | 5,847 px | 5,508 px | 3,493 px |
| 3 fast notches @30/46 ms | ~1,318 px | 479 px | 812 px |

Physics keeps a fast flick accelerating (12@50 max per-frame step 72 px, versus
138 px for Legacy), while `acceleration_max=4` keeps total travel close to the
v1 default. The fast 3-notch case is more restrained because Physics does not
promote every quick gap into a full saturation burst.

At 60 Hz (worst case) Physics T=260 emits 14 frames with a 19 px first/max step
and settles at 233 ms; Pulse T=260 has a 7 px first step but a 26 px max step
and settles at 267 ms. At 120 Hz Physics emits 27 frames (10 px first/max,
settle 233 ms).

## 4. Chosen profile (style version 2)

Built-in default (`AppSettings::default()` / `apply_default_style()`):

```text
motion_options.physics = true          # Physics engine
motion_options.precision = unit        # q = 1 (Fine)
easing_mode            = QuinticOut    # fallback if Physics is disabled
step_size_px           = 144
animation_time_ms      = 260
max_velocity           = 20
acceleration_max       = 4
tail_to_head_ratio     = 5             # inert in Physics
animation_easing       = true
horizontal_smoothness  = true
compositor_pacing      = true
wheel_output_mode      = SmoothPulses
engine_timing          = windows
```

Why this one:

- **Smoothest measured profile**: 35 frames at 160 Hz and a 7 px maximum step,
  the lowest of all tested modes; velocity changes by at most 1 px/frame in the
  steady ramp. At 60 Hz it still has the smallest maximum step (19 px).
- **Immediate**: first frame 7 px at 160 Hz (10 % of the notch, 13 ms to 10 %);
  50 % at 69 ms. It is not a slow-start S-curve, and it is far from the old
  500 ms Mac-like glide.
- **Continuous across notches**: Physics retargets the running state, removing
  the 7 → 29 px jump that defined the v1 "segmented" feel; continuous scrolling
  ramps 7 → 13 → 24 → 44 px over 2/4/12-notch bursts instead of restarting.
- **Controlled**: `acceleration_max=4` keeps 12@50 at 5,508 px (v1: 5,847) and
  3@33 at 533 px (v1: 640); a fast burst accelerates without flying away.
- **T=260 rather than 240/300**: 240 is snappier (32 frames, 8 px max, 90 % at
  150 ms, settle 213 ms); 300 is more floaty (41 frames, 6 px max, 90 % at
  188 ms, settle 275 ms). 260 is the balance point at 35 frames / 231 ms.

Tuning knobs if it still does not feel right: `animation_time_ms` (shorter =
snappier, longer = more glide), `acceleration_max` (lower = fast spins travel
less), `step_size_px` (distance per notch), and mode selection in Advanced
(Legacy/Pulse/Adaptive remain available as alternatives).

## 5. Migration and compatibility

- New settings field `style_default_version` (missing = 0). Current version 4.
- **v0 (old preset table)**: if `(step, time, max_velocity, acceleration_max)`
  exactly matches one of the nine removed presets, switch to the built-in
  default; custom four-slider values stay.
- **v1 (first preset-free default)**: if the config still matches the
  `144/190/20/8` sliders + QuinticOut + Fine, upgrade to the Physics default.
  Engine flags are ignored here, so manually trying Physics/flick/cadence at
  T=190/am=8 still upgrades; other custom v1 tweaks (e.g. T=230) stay.
- **Custom configs** are left untouched; only the version marker is bumped.
- **v2 (Physics default)** and **v3 (Physics + default WeChat pass-through)**:
  the feel is already current. v4 removes the default
  `weixin -> __disabled__` binding (under any key spelling) only when the
  config still matches the stock v3 default feel; a custom-style v3 config or
  any custom WeChat binding is kept, and any user can still assign "Disabled"
  to WeChat manually in Apps if desired.
- Migration also keeps user preferences that are not part of feel: Shift+wheel
  behaviour, profiles, app bindings, exclusions, hotkeys, language, theme,
  autostart, etc.
- `apply_default_style()` clears `suspend_v3_motion` and legacy timing because
  those would override the default; it also enables horizontal smoothing and
  compositor pacing. `style_default_version` stays additive under schema 3.

## 6. WeChat 公众号 pass-through experiment (reverted in style v4)

Real-use report: on WeChat 4.2 (`weixin.exe`), the 公众号 / official-account
message list scrolled "一顿一顿" (stepwise) while other WeChat pages were fine.
Server logs ruled out the engine: two notches 20–27 ms apart produced a clean
Physics trace (44–48 frames, max per-frame step 12–13 px, no discontinuity).
The list is inside WeChat's own `MMUIRenderSubWindowHW` (WeChat 4.x is Qt/C++
with its own list scrolling), so the likely cause is **double motion**: the
official-account list re-animates each incoming wheel message, and a 160 Hz
stream of 1 px wheel deltas keeps restarting/perturbing its own animation.

Experiment (v3): `weixin` was added to the default app bindings as **Disabled
(pass-through)**, so WeChat received ordinary whole-notch wheel input and ran
its native scrolling, while all other apps kept Physics.

Result: **reverted**. The 公众号 list still stepped with native WeChat
scrolling, and the other WeChat pages felt worse than with Physics. This rules
out "double smoothing with our 1 px stream" as the cause: the 公众号 list's
stutter is in WeChat's own list rendering / scroll handling and persists when
SmoothScroll is out of the loop. v4 removes the default binding; WeChat is back
on Physics 144/260/20/4 with all other apps.

If this is revisited, options are a WeChat-specific profile with different
timing (e.g. a longer `animation_time_ms` to give the heavy list more frames,
or a smaller `step_size_px`) or accepting native WeChat scroll for the whole
app — but native did not fix 公众号, so per-app tuning toward Physics is the
better direction. Per-page detection is not possible: 公众号 and the other
WeChat pages share the same `weixin.exe` window/process.

## 7. System-wide micro-freezes from the idle `DwmFlush` loop (fixed)

Real-use report: after SmoothScroll had been running for a day, typing, cursor
movement and clicking apps hitched for a moment ("卡住一会") system-wide.
Stopping the runtime made the hitches disappear immediately.

The native pacer thread ran `DwmFlush` at the 160 Hz display cadence even with
no wheel motion; the engine gate only skipped `Tick` messages, not the
`DwmFlush` call itself, so the resident tray process kept requesting DWM
composition all day. That matches the system-wide (not just scrolling)
character of the hitches: DWM/compositor stalls delay cursor, typing display
and window painting for every app while `DwmFlush` is driven from a background
process.

Fix: idle-gate the pacer. `PacerWake` is an auto-reset event shared by the
engine worker and pacer; on each captured wheel the engine sets `active=true`
and signals the event; the pacer runs `DwmFlush`/timer frames only while
`active` is true and otherwise blocks in `WaitForMultipleObjects([stop, wake])`.
When the engine finishes the motion it clears `active`; the next pacer loop
blocks again. Stop is bounded (2 s done event, then detach) because a locked /
idle desktop makes `DwmFlush` take 205–267 ms per call (measured) instead of
~5–17 ms; the idle gate means no such calls happen while nothing scrolls.
`DwmFlush` now happens only during scrolling; if the wake event cannot be
created, the gate falls back to 25 ms active polling rather than continuous
`DwmFlush`.

Verified with `platform_probe --pacer-only`: compositor idle 0 ticks/350 ms,
56 ticks after wake (160 Hz), 0 late ticks after active=false, stop 0 ms;
timer mode 0 idle / 20 active / 0 late. Runtime idle thread CPU dropped to 0
and the process no longer wakes 160 times/s while idle.

The follow-up full audit also fixed engine states that could keep `active`
true forever (cold Physics target ≤ quantum, Adaptive segment end rounding,
cap-drain races) — the same audit found these could have re-created the
idle-gate defeat in edge cases. See `docs/research/audit-2026-12-19.md`.

Round 2 closed the remaining pacer/runtime gaps: timer fallback now probes
`DwmFlush` every 2 s and returns to compositor pacing when it recovers; the
runtime polls display refresh (2 s) and restarts the pacer with the new rate
(compositor uses primary, timer uses cursor monitor); lock/unlock refreshes
hook + pacer; a hook-activity counter + cursor-move check reinstalls a silently
dropped `WH_MOUSE_LL`; and tray SHOW_SETTINGS/QUIT messages are gated by a
per-runtime cookie. The speed cap floor (600 px/s) is now aligned across
engine, sanitize and UI sliders.

Round 3 added: a hook liveness probe (zero-delta wheel is dropped by the OS
here, so a net-zero ±1 marker pair is used; two consecutive misses + idle/elevated
guards before reinstall) and slow-callback telemetry; random tray icon id +
per-config-dir tray window class; event-driven display/session/power
notifications (WTS dynamic, best-effort); settings `LockFileEx` fallback with
multi-thread contention stress; and a cleaner whole-notch contract:
`PreserveWholeNotches` is the legacy compatibility output (V3 off, no
acceleration) and preserves input notch count (3 rolling notches → exactly
three 120-unit steps; single −120 unchanged; cap still emits whole 120 chunks
with exact total). Tiny same-frame micro-delta middle-row timing remains the
only documented engine approximation (totals/first rows exact, ≥30-unit deltas
row-exact).

> 2.0.0 note (2026-12-20): the Round-3 idle liveness probe below is
> superseded. Its net-zero `+1`/`-1` wheel pair was observed by full-screen
> video players (Bilibili volume OSD) while the mouse was idle, and synthetic
> input reset the Windows idle timer. The runtime now compares physical Raw
> Input mouse activity with hook callbacks and injects nothing while idle;
> `probe_mouse_hook_alive` is diagnostic only and uses a swallowed
> same-position marker move. See `docs/research/audit-2026-12-19.md` §16.

## 8. Caveats

- No Xiaomi-published scroll curve, duration or deceleration number was found.
  T=260 / am=4 are reasoned mappings from Android's shorter momentum, Xiaomi's
  stated immediacy and measured smoothness, not a measurement of HyperOS.
- Touch sampling rate / 120 Hz display features are hardware-level and cannot be
  reproduced for a wheel; 1 px output + compositor pacing covers the
  high-frame-rate part.
- Feel is subjective and refresh-rate dependent: at 60 Hz the first frame is
  ~19 px and only ~14 frames are visible; at 120/160 Hz it is much finer.
- App-specific behaviour still belongs in profiles: per-app slider, V3 options,
  speed multiplier and profile bindings are unchanged.


## 9. Style v5 — Apple/iOS-style inertial default (2027-01-02)

User feedback on the style-v4 Xiaomi/HyperOS default: the acceleration on
rolling bursts felt harsh and the overall motion uncomfortable; asked to move
all scroll effects to an Apple-like style. Style v5 changes the single
built-in default to **Physics 144 px / 500 ms / max_velocity 15 /
acceleration_max 1.5**, Fine (q=1), QuinticOut fallback, horizontal smoothing
and compositor pacing on. The 500 ms settle mirrors iOS `UIScrollView`'s normal
`0.998/ms` deceleration (~500 ms time constant); the low acceleration cap keeps
bursts from flying away.

| Profile at 160 Hz (single -120 notch) | Frames | First / max step | 50 % | 90 % | Settle |
|---|---:|---:|---:|---:|---:|
| Style v4 Xiaomi/HyperOS (144/260/20/4) | 35 | 7 / 7 px | 69 ms | 162 ms | 231 ms |
| **Style v5 Apple/iOS inertial (144/500/15/1.5)** | **67** | **4 / 4 px** | **144 ms** | **338 ms** | **488 ms** |

At 60 Hz style v5 emits 28 frames with a 10 px first/max step and settles at
500 ms. Fast bursts: 2 notches at 50 ms -> 296 px (v4: 335); 12 notches at
50 ms -> 2,358 px (v4: 5,508) with a 25 px max step (v4: 72). Migration:
stock v2/v3/v4 (`144/260/20/4`) configs upgrade automatically; custom values
and non-feel preferences are kept; `style_default_version` becomes 5.


## 10. Style v6 — refined Apple-style default + Explorer UIA worker (2027-01-02)

Style v5 was a first Apple-like pass. Research synthesis and the live Explorer
trace drove two changes:

- **Feel**: Apple's WWDC "Designing Fluid Interfaces" guidance puts immediate
  response and momentum projection on critically damped springs with a
  0.3–0.4 s response, while `UIScrollView` uses an exponential `0.998/ms`
  deceleration tail and macOS smoothing tools center on the canonical 120-unit
  wheel notch. Style v6 therefore uses **Physics 120 px / 400 ms /
  max_velocity 20 / acceleration_max 2.5** with **flick momentum** enabled at
  Fine precision (q=1), QuinticOut fallback, horizontal smoothing and
  compositor pacing on. 120 px matches one real wheel notch; 2.5× acceleration
  gives ~2× fast-spin gain (similar to macOS Medium speed) while the 400 ms
  response sits in Apple's 0.3–0.4 s window and remains lighter than v5's
  500 ms settle. Flick momentum adds an inertial tail only for quick flicks.
- **Explorer**: live measurement showed `SetScrollPercent` takes ~9 ms per
  synchronous call, so calling it from the engine thread starved the 160 Hz
  pacer. All UIA resolution and `SetScrollPercent` work now runs on a dedicated
  worker thread; the engine queues per-axis unit deltas with latest-wins
  coalescing, the target cache persists across jobs, and stale/hidden targets
  re-resolve or drop without falling back to wheel emission into another pane.
  Unsupported panes fall back once and cache `unsupported` until a new
  selection arrives.

| Profile at 160 Hz (single -120 notch) | Frames | First / max step | 50 % | 90 % | Settle |
|---|---:|---:|---:|---:|---:|
| Style v5 Apple/iOS inertial (144/500/15/1.5) | 67 | 4 / 4 px | 144 ms | 338 ms | 488 ms |
| **Style v6 refined Apple/iOS (120/400/20/2.5 + flick)** | **53** | **4 / 4 px** | **112 ms** | **262 ms** | **381 ms** |

At 60 Hz style v6 emits 22 frames with a 10 px first/max step and settles at
~383 ms. Bursts: 2 notches at 50 ms -> 260 px (v5: 296); 12 notches at 50 ms
-> 3,015 px (v5: 2,358) with a 38 px max step (v5: 25), still well below the
old v4 aggressive 5,508 px / 72 px. A quick 4-notch flick at 20 ms spacing
picks up a momentum tail to 651 px over ~638 ms (without flick: 521 px / 475
ms). Migration: stock v5 configs (`144/500/15/1.5`, default flags) and stock
v2/v3/v4 configs (`144/260/20/4`) upgrade automatically to style v6; custom
values are kept; `style_default_version` becomes 6.
