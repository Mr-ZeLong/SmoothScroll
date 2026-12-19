#!/usr/bin/env node
// Generates research/engine/highres_vectors.json by driving the real Engine V3
// WASM through the high-resolution input path (input kind=1). oracle.js does
// the wrapper patch when SMOOTHSCROLL_HIGHRES=1; this script just records the
// measured traces so the Rust port can be checked frame-by-frame.
import fs from 'node:fs';
import { Engine } from './oracle.js';

const dt = 1000 / 120;
const detent = (at, delta, axis = 'v') => ({ at, delta, axis });
const roll = (h, gap, delta = -120, axis = 'v') =>
  Array.from({ length: h }, (_, i) => detent(i * gap, delta, axis));

const V = [];
const add = (id, settings, events, extra = {}) => {
  V.push({ id, dt, maxMs: 120000, settings, events, source: 'HighResWheel', ...extra });
};

// --- legacy / mixed high-res target shaping (soft-knee estimator) ----------
add('hr_legacy_single_boost4_unit', { high_res_soft_knee_boost: 4, motion_options: { precision: 'unit' } }, [detent(0, -120)]);
add('hr_legacy_two20_boost4_unit', { high_res_soft_knee_boost: 4, motion_options: { precision: 'unit' } }, [detent(0, -120), detent(20, -120)]);
add('hr_legacy_two50_boost4_unit', { high_res_soft_knee_boost: 4, motion_options: { precision: 'unit' } }, [detent(0, -120), detent(50, -120)]);
add('hr_legacy_three20_boost4_unit', { high_res_soft_knee_boost: 4, motion_options: { precision: 'unit' } }, [detent(0, -120), detent(20, -120), detent(40, -120)]);
add('hr_legacy_roll7x20_boost4_unit', { high_res_soft_knee_boost: 4, motion_options: { precision: 'unit' } }, roll(7, 20));
add('hr_legacy_roll12x50_boost4_unit', { high_res_soft_knee_boost: 4, motion_options: { precision: 'unit' } }, roll(12, 50));
add('hr_legacy_roll7x20_boost2_unit', { high_res_soft_knee_boost: 2, motion_options: { precision: 'unit' } }, roll(7, 20));
add('hr_legacy_roll7x20_boost4_legacy12', { high_res_soft_knee_boost: 4 }, roll(7, 20));
add('hr_legacy_slow_gap499_boost4_unit', { high_res_soft_knee_boost: 4, motion_options: { precision: 'unit' } }, [detent(0, -120), detent(499, -120)]);
add('hr_legacy_slow_gap500_boost4_unit', { high_res_soft_knee_boost: 4, motion_options: { precision: 'unit' } }, [detent(0, -120), detent(500, -120)]);
add('hr_legacy_reversal_boost0_unit', { motion_options: { precision: 'unit' } }, [detent(0, -120), detent(20, 120), detent(40, 120)]);
add('hr_legacy_reversal_boost4_unit', { high_res_soft_knee_boost: 4, motion_options: { precision: 'unit' } }, [detent(0, -120), detent(20, 120), detent(40, 120)]);
add('hr_legacy_quad_boost4_unit', { high_res_soft_knee_boost: 4, motion_options: { precision: 'unit' } }, [detent(0, -60), detent(20, -240), detent(40, -120)]);

// --- high-res stop grace (fast 300-unit drain after quiet > grace_ms) -------
add('hr_legacy_grace10_three20_unit', { high_res_grab_grace_ms: 10, motion_options: { precision: 'unit' } }, [detent(0, -120), detent(20, -120), detent(40, -120)]);
add('hr_legacy_grace30_three20_unit', { high_res_grab_grace_ms: 30, motion_options: { precision: 'unit' } }, [detent(0, -120), detent(20, -120), detent(40, -120)]);
add('hr_legacy_grace60_three20_unit', { high_res_grab_grace_ms: 60, motion_options: { precision: 'unit' } }, [detent(0, -120), detent(20, -120), detent(40, -120)]);
add('hr_legacy_grace10_roll7x20_unit', { high_res_grab_grace_ms: 10, motion_options: { precision: 'unit' } }, roll(7, 20));
add('hr_legacy_grace30_roll7x20_unit', { high_res_grab_grace_ms: 30, motion_options: { precision: 'unit' } }, roll(7, 20));
add('hr_legacy_grace100_roll7x20_unit', { high_res_grab_grace_ms: 100, motion_options: { precision: 'unit' } }, roll(7, 20));
add('hr_legacy_grace100_boost4_roll7x20_unit', { high_res_grab_grace_ms: 100, high_res_soft_knee_boost: 4, motion_options: { precision: 'unit' } }, roll(7, 20));
add('hr_legacy_grace200_boost4_roll7x20_unit', { high_res_grab_grace_ms: 200, high_res_soft_knee_boost: 4, motion_options: { precision: 'unit' } }, roll(7, 20));
add('hr_legacy_grace10_two100_unit', { high_res_grab_grace_ms: 10, motion_options: { precision: 'unit' } }, [detent(0, -120), detent(100, -120)]);
add('hr_legacy_grace50_two100_unit', { high_res_grab_grace_ms: 50, motion_options: { precision: 'unit' } }, [detent(0, -120), detent(100, -120)]);
add('hr_legacy12_grace10_three20', { high_res_grab_grace_ms: 10 }, [detent(0, -120), detent(20, -120), detent(40, -120)]);
add('hr_legacy12_grace100_roll7x20', { high_res_grab_grace_ms: 100 }, roll(7, 20));
add('hr_legacy_grace0_three20_unit', { high_res_grab_grace_ms: 0, motion_options: { precision: 'unit' } }, [detent(0, -120), detent(20, -120), detent(40, -120)]);
add('hr_legacy_grace10_positive_three20_unit', { high_res_grab_grace_ms: 10, motion_options: { precision: 'unit' } }, [detent(0, 120), detent(20, 120), detent(40, 120)]);
add('hr_legacy_grace10_span1200_roll7x20_unit', { high_res_grab_grace_ms: 10, screen_span_scale: true, high_res_soft_knee_boost: 4, motion_options: { precision: 'unit' } }, roll(7, 20), { monitor_height_px: 1200 });
add('hr_cadence_grace10_three20_unit', { high_res_grab_grace_ms: 10, motion_options: { detent_cadence: true, precision: 'unit' } }, [detent(0, -120), detent(20, -120), detent(40, -120)]);
add('hr_cadence_grace100_boost4_roll7x20_unit', { high_res_grab_grace_ms: 100, high_res_soft_knee_boost: 4, motion_options: { detent_cadence: true, precision: 'unit' } }, roll(7, 20));
add('hr_physics_grace100_roll7x20_unit', { high_res_grab_grace_ms: 100, motion_options: { physics: true, precision: 'unit' } }, roll(7, 20));
add('hr_physics_grace100_boost4_roll7x20_unit', { high_res_grab_grace_ms: 100, high_res_soft_knee_boost: 4, motion_options: { physics: true, precision: 'unit' } }, roll(7, 20));
add('hr_physics_grace30_three20_unit', { high_res_grab_grace_ms: 30, motion_options: { physics: true, precision: 'unit' } }, [detent(0, -120), detent(20, -120), detent(40, -120)]);
add('hr_physics_grace10_three20_unit', { high_res_grab_grace_ms: 10, motion_options: { physics: true, precision: 'unit' } }, [detent(0, -120), detent(20, -120), detent(40, -120)]);
add('hr_physics_grace100_roll12x50_unit', { high_res_grab_grace_ms: 100, motion_options: { physics: true, precision: 'unit' } }, roll(12, 50));
add('hr_adaptive_grace100_roll7x20_unit', { high_res_grab_grace_ms: 100, motion_options: { adaptive: true, precision: 'unit' } }, roll(7, 20));
add('hr_adaptive_grace10_three20_unit', { high_res_grab_grace_ms: 10, motion_options: { adaptive: true, precision: 'unit' } }, [detent(0, -120), detent(20, -120), detent(40, -120)]);

// --- extra grace boundary / reversal / cap / coarse-quantum cases ----------
add('hr_legacy_grace10_single360_unit', { high_res_grab_grace_ms: 10, motion_options: { precision: 'unit' } }, [detent(0, -360)]);
add('hr_physics_grace10_single360_unit', { high_res_grab_grace_ms: 10, motion_options: { physics: true, precision: 'unit' } }, [detent(0, -360)]);
add('hr_physics_grace10_single600_unit', { high_res_grab_grace_ms: 10, motion_options: { physics: true, precision: 'unit' } }, [detent(0, -600)]);
add('hr_legacy_grace10_after_trigger_event', { high_res_grab_grace_ms: 10, motion_options: { precision: 'unit' } }, [detent(0, -120), detent(20, -120), detent(40, -120), detent(80, -120)]);
add('hr_physics_grace10_after_trigger_event', { high_res_grab_grace_ms: 10, motion_options: { physics: true, precision: 'unit' } }, [detent(0, -120), detent(20, -120), detent(40, -120), detent(80, -120)]);
add('hr_legacy_grace100_reversal_mixed', { high_res_grab_grace_ms: 100, high_res_soft_knee_boost: 4, motion_options: { precision: 'unit' } }, [detent(0, -120), detent(20, 120), detent(40, 120)]);
add('hr_physics_grace100_reversal_mixed', { high_res_grab_grace_ms: 100, high_res_soft_knee_boost: 4, motion_options: { physics: true, precision: 'unit' } }, [detent(0, -120), detent(20, 120), detent(40, 120)]);
add('hr_legacy_grace10_cap1000_roll7x20', { high_res_grab_grace_ms: 10, max_speed_px_s: 1000, high_res_soft_knee_boost: 4, motion_options: { precision: 'unit' } }, roll(7, 20));
add('hr_physics_grace100_cap1000_roll7x20', { high_res_grab_grace_ms: 100, max_speed_px_s: 1000, high_res_soft_knee_boost: 4, motion_options: { physics: true, precision: 'unit' } }, roll(7, 20));
add('hr_legacy_grace10_slow3_100ms', { high_res_grab_grace_ms: 10, motion_options: { precision: 'unit' } }, [detent(0, -120), detent(100, -120), detent(200, -120)]);
add('hr_physics_grace100_slow3_100ms', { high_res_grab_grace_ms: 100, motion_options: { physics: true, precision: 'unit' } }, [detent(0, -120), detent(100, -120), detent(200, -120)]);
add('hr_legacy_grace10_precision_legacy_three20', { high_res_grab_grace_ms: 10, motion_options: { precision: 'legacy' } }, [detent(0, -120), detent(20, -120), detent(40, -120)]);
add('hr_legacy_grace10_precision_twelve_three20', { high_res_grab_grace_ms: 10, motion_options: { precision: 'twelve' } }, [detent(0, -120), detent(20, -120), detent(40, -120)]);
add('hr_physics_grace100_precision_twelve_roll7x20', { high_res_grab_grace_ms: 100, high_res_soft_knee_boost: 4, motion_options: { physics: true, precision: 'twelve' } }, roll(7, 20));
add('hr_legacy_grace10_span1200_three20', { high_res_grab_grace_ms: 10, screen_span_scale: true, motion_options: { precision: 'unit' } }, [detent(0, -120), detent(20, -120), detent(40, -120)], { monitor_height_px: 1200 });
add('hr_physics_grace100_span1200_roll7x20', { high_res_grab_grace_ms: 100, screen_span_scale: true, high_res_soft_knee_boost: 4, motion_options: { physics: true, precision: 'unit' } }, roll(7, 20), { monitor_height_px: 1200 });
add('hr_horizontal_legacy_grace10_three20', { high_res_grab_grace_ms: 10, motion_options: { precision: 'unit' } }, [detent(0, -120, 'h'), detent(20, -120, 'h'), detent(40, -120, 'h')]);
add('hr_horizontal_physics_grace100_roll7x20', { high_res_grab_grace_ms: 100, motion_options: { physics: true, precision: 'unit' } }, roll(7, 20, -120, 'h'));
add('hr_adaptive_grace100_boost4_roll12x50', { high_res_grab_grace_ms: 100, high_res_soft_knee_boost: 4, motion_options: { adaptive: true, precision: 'unit' } }, roll(12, 50));
add('hr_cadence_grace100_precision_twelve_roll12x50', { high_res_grab_grace_ms: 100, motion_options: { detent_cadence: true, precision: 'twelve' } }, roll(12, 50));

// --- precision / cap isolation cases ----------------------------------------
add('hr_physics_roll7x20_boost4_twelve', { high_res_soft_knee_boost: 4, motion_options: { physics: true, precision: 'twelve' } }, roll(7, 20));
add('hr_physics_roll12x50_twelve', { motion_options: { physics: true, precision: 'twelve' } }, roll(12, 50));
add('hr_legacy_roll7x20_boost4_twelve', { high_res_soft_knee_boost: 4, motion_options: { precision: 'twelve' } }, roll(7, 20));
add('hr_legacy_grace10_three20_precision_legacy', { high_res_grab_grace_ms: 10, motion_options: { precision: 'legacy' } }, [detent(0, -120), detent(20, -120), detent(40, -120)]);
add('hr_legacy_cap1000_roll7x20_boost4', { max_speed_px_s: 1000, high_res_soft_knee_boost: 4, motion_options: { precision: 'unit' } }, roll(7, 20));
add('hr_legacy_cap1000_three20_boost4', { max_speed_px_s: 1000, high_res_soft_knee_boost: 4, motion_options: { precision: 'unit' } }, [detent(0, -120), detent(20, -120), detent(40, -120)]);
add('hr_physics_cap1000_roll7x20_boost4', { max_speed_px_s: 1000, high_res_soft_knee_boost: 4, motion_options: { physics: true, precision: 'unit' } }, roll(7, 20));
add('hr_physics_cap1000_three20_boost4', { max_speed_px_s: 1000, high_res_soft_knee_boost: 4, motion_options: { physics: true, precision: 'unit' } }, [detent(0, -120), detent(20, -120), detent(40, -120)]);
add('hr_cadence_cap1000_roll7x20_boost4', { max_speed_px_s: 1000, high_res_soft_knee_boost: 4, motion_options: { detent_cadence: true, precision: 'unit' } }, roll(7, 20));

// --- grace edge/stress cases (threshold boundaries, repeated triggers) -----
add('hr_physics_grace10_single_d250_unit', { high_res_grab_grace_ms: 10, motion_options: { physics: true, precision: 'unit' } }, [detent(0, -250)]);
add('hr_physics_grace10_single_d251_unit', { high_res_grab_grace_ms: 10, motion_options: { physics: true, precision: 'unit' } }, [detent(0, -251)]);
add('hr_legacy_grace10_single_d250_unit', { high_res_grab_grace_ms: 10, motion_options: { precision: 'unit' } }, [detent(0, -250)]);
add('hr_legacy_grace10_single_d251_unit', { high_res_grab_grace_ms: 10, motion_options: { precision: 'unit' } }, [detent(0, -251)]);
add('hr_physics_grace10_three100_unit', { high_res_grab_grace_ms: 10, motion_options: { physics: true, precision: 'unit' } }, [detent(0, -100), detent(20, -100), detent(40, -100)]);
add('hr_legacy_grace10_three100_unit', { high_res_grab_grace_ms: 10, motion_options: { precision: 'unit' } }, [detent(0, -100), detent(20, -100), detent(40, -100)]);
add('hr_physics_grace10_roll7x20_boost4_unit', { high_res_grab_grace_ms: 10, high_res_soft_knee_boost: 4, motion_options: { physics: true, precision: 'unit' } }, roll(7, 20));
add('hr_adaptive_grace10_roll7x20_boost4_unit', { high_res_grab_grace_ms: 10, high_res_soft_knee_boost: 4, motion_options: { adaptive: true, precision: 'unit' } }, roll(7, 20));
add('hr_legacy_grace10_roll7x20_boost4_unit', { high_res_grab_grace_ms: 10, high_res_soft_knee_boost: 4, motion_options: { precision: 'unit' } }, roll(7, 20));
add('hr_cadence_grace10_roll7x20_boost4_unit', { high_res_grab_grace_ms: 10, high_res_soft_knee_boost: 4, motion_options: { detent_cadence: true, precision: 'unit' } }, roll(7, 20));
add('hr_physics_grace30_roll12x20_boost4_unit', { high_res_grab_grace_ms: 30, high_res_soft_knee_boost: 4, motion_options: { physics: true, precision: 'unit' } }, roll(12, 20));
add('hr_adaptive_grace30_roll12x20_boost4_unit', { high_res_grab_grace_ms: 30, high_res_soft_knee_boost: 4, motion_options: { adaptive: true, precision: 'unit' } }, roll(12, 20));
add('hr_legacy_grace30_roll12x20_boost4_unit', { high_res_grab_grace_ms: 30, high_res_soft_knee_boost: 4, motion_options: { precision: 'unit' } }, roll(12, 20));
add('hr_cadence_grace30_roll12x20_boost4_unit', { high_res_grab_grace_ms: 30, high_res_soft_knee_boost: 4, motion_options: { detent_cadence: true, precision: 'unit' } }, roll(12, 20));

// --- screen-span normalization (ctx+56 = monitor height / 1080) ------------
add('hr_legacy_span1200_boost4_unit', { screen_span_scale: true, high_res_soft_knee_boost: 4, motion_options: { precision: 'unit' } }, roll(3, 50), { monitor_height_px: 1200 });
add('hr_legacy_span2160_clamped_boost4_unit', { screen_span_scale: true, high_res_soft_knee_boost: 4, motion_options: { precision: 'unit' } }, roll(3, 50), { monitor_height_px: 2160 });
add('hr_legacy_span500_clamped_unit', { screen_span_scale: true, motion_options: { precision: 'unit' } }, [detent(0, -120)], { monitor_height_px: 500 });
add('hr_legacy_span1200_unit', { screen_span_scale: true, motion_options: { precision: 'unit' } }, [detent(0, -120)], { monitor_height_px: 1200 });
add('hr_legacy_span1200_unscaled_off', { screen_span_scale: false, motion_options: { precision: 'unit' } }, [detent(0, -120)], { monitor_height_px: 1200 });
add('hr_physics_span1200_unit', { screen_span_scale: true, motion_options: { physics: true, precision: 'unit' } }, [detent(0, -120), detent(50, -120)], { monitor_height_px: 1200 });

// --- physics / adaptive / cadence -------------------------------------------
add('hr_physics_single_unit', { motion_options: { physics: true, precision: 'unit' } }, [detent(0, -120)]);
add('hr_physics_two50_boost4_unit', { high_res_soft_knee_boost: 4, motion_options: { physics: true, precision: 'unit' } }, [detent(0, -120), detent(50, -120)]);
add('hr_physics_three20_boost4_unit', { high_res_soft_knee_boost: 4, motion_options: { physics: true, precision: 'unit' } }, [detent(0, -120), detent(20, -120), detent(40, -120)]);
add('hr_physics_roll7x20_boost4_unit', { high_res_soft_knee_boost: 4, motion_options: { physics: true, precision: 'unit' } }, roll(7, 20));
add('hr_physics_roll12x50_boost4_unit', { high_res_soft_knee_boost: 4, motion_options: { physics: true, precision: 'unit' } }, roll(12, 50));
add('hr_adaptive_roll12x50_boost4_unit', { high_res_soft_knee_boost: 4, motion_options: { adaptive: true, precision: 'unit' } }, roll(12, 50));
add('hr_physics_flick_on_0_60_100_120', { motion_options: { physics: true, precision: 'unit', flick_momentum: true } }, [detent(0, -120), detent(60, -120), detent(100, -120), detent(120, -120)]);
add('hr_physics_flick_off_0_60_100_120', { motion_options: { physics: true, precision: 'unit' } }, [detent(0, -120), detent(60, -120), detent(100, -120), detent(120, -120)]);
add('hr_adaptive_single_unit', { motion_options: { adaptive: true, precision: 'unit' } }, [detent(0, -120)]);
add('hr_adaptive_2x50_unit', { motion_options: { adaptive: true, precision: 'unit' } }, [detent(0, -120), detent(50, -120)]);
add('hr_adaptive_roll12x50_unit', { motion_options: { adaptive: true, precision: 'unit' } }, roll(12, 50));
add('hr_adaptive_roll7x20_boost4_unit', { high_res_soft_knee_boost: 4, motion_options: { adaptive: true, precision: 'unit' } }, roll(7, 20));
add('hr_adaptive_flick_on_0_60_100_120', { motion_options: { adaptive: true, precision: 'unit', flick_momentum: true } }, [detent(0, -120), detent(60, -120), detent(100, -120), detent(120, -120)]);
add('hr_cadence_single_unit', { motion_options: { detent_cadence: true, precision: 'unit' } }, [detent(0, -120)]);
add('hr_cadence_roll7x20_boost4_unit', { high_res_soft_knee_boost: 4, motion_options: { detent_cadence: true, precision: 'unit' } }, roll(7, 20));
add('hr_cadence_roll12x50_boost4_unit', { high_res_soft_knee_boost: 4, motion_options: { detent_cadence: true, precision: 'unit' } }, roll(12, 50));

// --- horizontal high-res (on_hwheel wrapper is patched too) -----------------
add('hr_horizontal_two20_boost4_unit', { high_res_soft_knee_boost: 4, motion_options: { precision: 'unit' } }, [detent(0, -120, 'h'), detent(20, -120, 'h')]);
add('hr_horizontal_physics_two50_boost4_unit', { high_res_soft_knee_boost: 4, motion_options: { physics: true, precision: 'unit' } }, [detent(0, -120, 'h'), detent(50, -120, 'h')]);

const out = { description: 'High-resolution input (kind=1) golden vectors measured from patched Engine V3 WASM (SMOOTHSCROLL_HIGHRES=1).', dt, vectors: [] };
for (const v of V) {
  const engine = await Engine.create(v.settings);
  try {
    const opts = { dt: v.dt, maxMs: v.maxMs };
    if (v.monitor_height_px) opts.ctxSpan = v.monitor_height_px / 1080;
    const r = engine.run(v.events, opts);
    if (r.pending) throw new Error('vector did not settle: ' + v.id);
    const expected = {
      total: r.total,
      steps: r.steps,
      rows: r.rows,
      firstMs: r.firstMs,
      lastMs: r.lastMs,
    };
    out.vectors.push({ ...v, expected });
    console.log(v.id.padEnd(44), 'total', JSON.stringify(r.total).padEnd(12), 'steps', r.steps.length, 'rows', r.rows.length);
  } finally {
    engine.free();
  }
}
fs.writeFileSync(new URL('./highres_vectors.json', import.meta.url), JSON.stringify(out, null, 2));
console.log('wrote', out.vectors.length, 'high-res vectors');
