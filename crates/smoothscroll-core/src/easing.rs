//! Easing curves used by the legacy/Pulse motion engine.
//!
//! This matches the curve preview exported by the Tauri frontend (the
//! `Ru` helper in the settings bundle):
//! - CubicOut: 1 - (1-p)^3
//! - QuinticOut: 1 - (1-p)^5
//! - ExponentialOut: 1 - exp(-(2 + tail_to_head_ratio) * p)
//! - Linear: p
//! - Pulse: normalized smooth start/end curve `a(k*p) / a(k)` with k in 1..8
//!   (default 4), where `a(c) = c + expm1(-c)` for c in [0, 1] and
//!   `1 - (1 - e^-1) * e^(1-c)` for c >= 1.
//!
//! When easing is disabled (`animation_easing == false`) the curve is linear
//! but the animation duration still applies.

use crate::settings::EasingMode;

/// Evaluate an easing curve at normalized progress `p` in `[0, 1]`.
pub fn ease(
    mode: EasingMode,
    progress: f64,
    tail_to_head_ratio: f64,
    animation_easing: bool,
) -> f64 {
    let p = progress.clamp(0.0, 1.0);
    if !animation_easing || mode == EasingMode::Linear {
        return p;
    }
    match mode {
        EasingMode::ExponentialOut => {
            let tail = if tail_to_head_ratio.is_finite() {
                tail_to_head_ratio.clamp(1.0, 20.0)
            } else {
                4.0
            };
            1.0 - (-(2.0 + tail) * p).exp()
        }
        EasingMode::CubicOut => 1.0 - (1.0 - p).powi(3),
        EasingMode::QuinticOut => 1.0 - (1.0 - p).powi(5),
        EasingMode::Linear => p,
        EasingMode::Pulse => {
            let k = if tail_to_head_ratio.is_finite() {
                tail_to_head_ratio.clamp(1.0, 8.0)
            } else {
                4.0
            };
            if p <= 0.0 {
                0.0
            } else if p >= 1.0 {
                1.0
            } else {
                pulse_a(k * p) / pulse_a(k)
            }
        }
    }
}

/// Normalized Pulse shaping function from the frontend preview. `a(c)` rises
/// smoothly from 0 with zero initial velocity and approaches 1 with zero
/// terminal velocity.
fn pulse_a(c: f64) -> f64 {
    if c < 0.001 {
        // Taylor expansion avoids catastrophic cancellation near zero.
        let c2 = c * c;
        c2 * (0.5 + c * (-1.0 / 6.0 + c * (1.0 / 24.0 - c / 120.0)))
    } else if c < 1.0 {
        c + (-c).exp_m1()
    } else {
        std::f64::consts::E.recip() - (1.0 - std::f64::consts::E.recip()) * (1.0 - c).exp_m1()
    }
}

/// Convenience: the velocity multiplier implied by an easing curve at
/// progress `p`, i.e. derivative estimate used for tests and diagnostics.
pub fn ease_velocity(
    mode: EasingMode,
    progress: f64,
    tail_to_head_ratio: f64,
    animation_easing: bool,
) -> f64 {
    let h = 1e-4;
    let a = (progress - h).clamp(0.0, 1.0);
    let b = (progress + h).clamp(0.0, 1.0);
    if (b - a).abs() < f64::EPSILON {
        return 0.0;
    }
    (ease(mode, b, tail_to_head_ratio, animation_easing)
        - ease(mode, a, tail_to_head_ratio, animation_easing))
        / (b - a)
}

/// Sample the curve for drawing a preview (N+1 points, inclusive).
pub fn sample_curve(
    mode: EasingMode,
    tail_to_head_ratio: f64,
    animation_easing: bool,
    samples: usize,
) -> Vec<f32> {
    let n = samples.max(1);
    (0..=n)
        .map(|i| {
            ease(
                mode,
                i as f64 / n as f64,
                tail_to_head_ratio,
                animation_easing,
            ) as f32
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn endpoints_are_normalized() {
        for mode in EasingMode::ALL {
            if *mode == EasingMode::ExponentialOut {
                // The Tauri preview's exponential curve is intentionally not
                // normalized to exactly 1 (it converges asymptotically).
                assert!(ease(*mode, 0.0, 4.0, true).abs() < 1e-9);
                assert!((ease(*mode, 1.0, 4.0, true) - 1.0).abs() < 0.01);
            } else {
                assert!((ease(*mode, 0.0, 4.0, true)).abs() < 1e-9, "{mode:?}");
                assert!((ease(*mode, 1.0, 4.0, true) - 1.0).abs() < 1e-9, "{mode:?}");
            }
        }
    }

    #[test]
    fn pulse_matches_frontend_reference() {
        // Values generated from the Tauri frontend Ru("Pulse") with tail 4.
        let cases = [
            (0.0, 0.0),
            (0.01, 0.000_815),
            (0.1, 0.072_605),
            (0.25, 0.379_833),
            (0.5, 0.792_394),
            (0.75, 0.944_166),
            (1.0, 1.0),
        ];
        for (p, expected) in cases {
            let got = ease(EasingMode::Pulse, p, 4.0, true);
            assert!(
                (got - expected).abs() < 2e-4,
                "p={p}: got {got}, expected {expected}"
            );
        }
    }

    #[test]
    fn curves_are_monotonic() {
        for mode in EasingMode::ALL {
            let mut last = 0.0;
            for i in 0..=100 {
                let v = ease(*mode, i as f64 / 100.0, 5.0, true);
                assert!(v + 1e-9 >= last, "{mode:?} not monotonic at {i}");
                last = v;
            }
        }
    }

    #[test]
    fn easing_disabled_is_linear() {
        for mode in EasingMode::ALL {
            assert!((ease(*mode, 0.37, 5.0, false) - 0.37).abs() < 1e-12);
        }
    }
}
