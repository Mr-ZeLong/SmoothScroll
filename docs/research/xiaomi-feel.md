# Xiaomi / HyperOS scroll feel — research and default tuning

Date: 2026-12-19. Scope: choosing the single built-in scroll feel after removing
the quick-start presets. Research question: what makes Xiaomi's scrolling feel
"silky" while staying "跟手" (attached to the hand, immediate), and how does that
map onto SmoothScroll's wheel-motion parameters?

## TL;DR

- There is no public MIUI/HyperOS scroll-physics spec. The useful evidence is
  the Android baseline (AOSP `OverScroller`) plus Xiaomi's own priorities and
  user reviews: immediate onset, lower damping, quick crisp stop.
- Android-family flings decelerate faster than iOS: AOSP uses a friction spline
  (default friction `0.015`, deceleration rate `ln(0.78)/ln(0.90) ≈ 2.36`) and
  stops sooner, while iOS `UIScrollView` decays at `0.998/ms` (`0.99` fast) and
  keeps gliding. Flutter's platform guide summarises the same contrast: Android
  reaches speed faster and stops more abruptly; iOS gains speed gradually and
  stays "slippery" at low speed. The user's "Apple feels delayed" is consistent
  with a long glide, not with bad tracking (both platforms track 1:1 in contact).
- SmoothScroll's old Mac-like feel (`100 px / 500 ms / Pulse`) was a caricature
  of that long glide: 1 px in the first 160 Hz frame, 50 % at ~194 ms, 90 % at
  ~381 ms, settle at 500 ms. The old built-in default (`144 / 220 ms`,
  `QuinticOut`, 12-unit chunks) was already quicker but visibly stepped.
- New single default: **Legacy easing + Fine (1 px) precision, `step=144`,
  `T=190 ms`, `max_velocity=20`, `acceleration_max=8`, `QuinticOut`,
  `tail=5`**, plus horizontal smoothing and compositor pacing on.
  It starts immediately (first 160 Hz frame ≈ 23 px), reaches 50 % in ~25 ms and
  90 % in ~75 ms, and settles at ~194 ms with every pixel emitted.
- The removed presets are migrated once by `style_default_version`: configs
  whose four feel sliders exactly match an old preset move to the built-in
  default; custom values are kept. Other preferences (Shift+wheel, exclusions,
  profiles, hotkeys, profile bindings) are untouched.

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

Takeaway for a **mouse-wheel** smoother: Xiaomi's feel is about a low-latency
onset and a decisive, quickly decaying glide. It is not a long springy slide,
and it is not a slow-in S-curve. Phone overscroll/spring effects do not map to
injected wheel events and were not imitated.

## 2. What SmoothScroll can express

From `docs/research/engine-v3.md` and the oracle vectors:

| Path | Onset | Shape | Precision | Notes |
|---|---|---|---|---|
| Pulse (`easing_mode=Pulse`, Fine) | slow: ~2 px first 160 Hz frame | S-curve, fast middle, long tail | 1 px | Old Mac-like used this with T=500; even at T=220 it starts later than the chosen default. |
| Adaptive | Pulse for a single detent | Physics only on follow-ups | 1 px | Same slow single-notch onset as Pulse. |
| Physics | ~9 px first 160 Hz frame | velocity plateau then exponential/linear decay | 1 px | Natural "fling" feel, but 50 % only at ~56 ms and 90 % at ~131 ms; reads softer/less attached. |
| Legacy `QuinticOut` + **Fine** | immediate: ~23 px first 160 Hz frame | front-loaded ease-out | 1 px | Fine (`precision=unit`) is what removes the old 12-unit chunks; legacy + Fine is a real oracle-verified path. |
| Legacy `ExponentialOut` | abrupt: 34 px first 120 Hz frame | very front-loaded | 1 px | Too jumpy. |
| Legacy `CubicOut` | 16 px first 120 Hz frame | moderate ease-out | 1 px | Less immediate than Quintic; 90 % at ~125 ms. |

`Legacy` here only means the easing-based engine path rather than the
Physics/Adaptive state machine; `v3_active` is false and the UI labels the mode
"Legacy". Fine precision still applies because the routing layer sets output
quantum `q=1` for `precision=unit` even when `v3_active=false`.

## 3. Chosen profile and measured behaviour

Built-in default (`AppSettings::default()` / `apply_default_style()`):

```text
easing_mode       = QuinticOut
animation_easing  = true
precision         = unit (q = 1)
step_size_px      = 144
animation_time_ms = 190
max_velocity      = 20
acceleration_max  = 8
tail_to_head_ratio= 5        (inert for QuinticOut)
horizontal_smoothness = true
compositor_pacing = true
wheel_output_mode = SmoothPulses
engine_timing     = windows
```

Oracle measurements, single `-120` notch, 160 Hz (the target machine's refresh
rate), 120 Hz and 60 Hz:

| Profile | First frame | 50 % | 90 % | Settle | Frames @160 Hz |
|---|---|---|---|---|---|
| Old Mac-like 100/500/15/6, Pulse, Fine | 1 px | 194 ms | 381 ms | 500 ms | 67 |
| Old built-in default 144/220/20/10, Quintic, q12 | 24 px | 31 ms | 88 ms | 225 ms | 11 |
| **New default 144/190/20/8, Quintic, Fine** | **23 px** | **25 ms** | **75 ms** | **194 ms** | **20** |
| Physics alt 144/220/20/6, Fine | 9 px | 56 ms | 131 ms | 194 ms | 29 |
| Pulse alt 144/200/20/8, Fine | 2 px | 50 ms | 113 ms | 200 ms | 29 |

Fast-burst totals @160 Hz (3 notches / 4 notches / 12 notches, spaced 33 ms /
50 ms / 50 ms):

| Profile | 3@33 ms | 4@50 ms | 12@50 ms |
|---|---|---|---|
| Old Mac-like | 484 px | 682 px | 4,832 px |
| Old built-in default (am=10) | 696 px | 984 px | 7,020 px |
| **New default (am=8)** | **640 px** | **896 px** | **5,847 px** |
| Physics am=6 | 601 px | 1,422 px | 8,029 px |

`animation_time_ms=190` is the main latency cut; `Fine` gives 16 frames at
120 Hz and 20 at 160 Hz instead of 9 / 11 chunks. `acceleration_max=8` keeps
fast spins from running away (12@50 is ~17 % shorter than the old default)
while leaving a 3-notch flick close to the old behaviour. The settings remain
fully adjustable in Advanced; "re-run setup wizard" restores this default.

### Why not the alternatives?

- **Pulse / Adaptive**: the slow onset (2–3 px in the first frame) and S-curve
  are the part of the old Mac-like feel that reads as "delay". Adaptive only
  improves multi-event bursts; a single notch is still Pulse.
- **Physics**: attractive 29-frame glide, but 50 % arrives at 56 ms and 90 % at
  131 ms; it feels more like coasting than following the wheel. It also changes
  burst totals more (4@50 = 2.5× base) and ignores `max_velocity` for a single
  notch.
- **ExponentialOut / CubicOut**: more front-loaded or less immediate; 34 px or
  16 px first frames without the clean Quintic decay.

## 4. Migration and compatibility

- New settings field `style_default_version` (missing = 0) marks configs written
  before presets were removed.
- On load/import, a version-0 config whose `(step, time, max_velocity,
  acceleration_max)` exactly matches one of the nine removed presets is switched
  to the built-in default via `apply_default_style()`. A custom four-slider
  combination is left untouched.
- Migration also keeps user preferences that are not part of feel: Shift+wheel
  behaviour, profiles, app bindings, exclusions, hotkeys, language, theme,
  autostart, etc.
- `apply_default_style()` clears `suspend_v3_motion` and legacy timing because
  those would override the default; it also enables horizontal smoothing and
  compositor pacing.
- The v1.41 settings schema stays `3`; the new field is additive and older/unknown
  consumers keep ignoring it (unknown fields are preserved by `extra`).

## 5. Caveats

- No Xiaomi-published scroll curve, duration or deceleration number was found;
  T=190 ms is a reasoned mapping from Android's shorter momentum and Xiaomi's
  stated immediacy, not a measurement of HyperOS.
- Touch sampling rate / 120 Hz display features are hardware-level and cannot be
  reproduced for a wheel; 1 px output + compositor pacing covers the high-frame-
  rate part.
- Feel is subjective and display-refresh dependent: at 60 Hz the first frame is
  ~53 px (37 % of a notch) and only ~9 frames are visible; at 120/160 Hz it is
  much finer. Tune `animation_time_ms` in Advanced if a slower glide is wanted.
- App-specific behaviour still belongs in profiles: per-app slider, V3 options,
  and speed multiplier are unchanged.
