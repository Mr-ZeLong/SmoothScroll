#!/usr/bin/env node
/*
 * SmoothScroll Engine V3 oracle (ESM; research/engine/package.json has "type":"module").
 * Wraps the real smoothscroll_core WASM (extracted from the installed app) and
 * exposes a small synchronous API for black-box testing / vector generation.
 *
 * Usage:
 *   import { Engine, run } from './oracle.js';
 *   const e = await Engine.create(settingsJson);
 *   e.wheel(delta, atMs);           // vertical wheel event (delta wheel units, atMs timestamp)
 *   e.hwheel(delta, atMs);          // horizontal wheel event
 *   e.step(dtMs);                   // advance simulation by dtMs, returns [y, x] integer output units
 *   e.pending;                      // boolean: work left
 *   e.reset(); e.free();
 *   e.update(newSettings);
 *   const r = await run(settings, events, {dt, maxMs}); // one-shot
 *   // r = {rows, steps, total, firstMs, lastMs, pending}
 *
 * CLI:
 *   node research/engine/oracle.js '{"easing_mode":"Linear"}' '[{"at":0,"delta":-120}]' [dtMs=8.3333] [maxMs=5000]
 *   node research/engine/oracle.js --json ...   # machine friendly, includes every per-step [y,x]
 *   node research/engine/oracle.js --demo       # quick demo of default/Pulse/Physics/Adaptive
 */
import fs from 'node:fs';
import path from 'node:path';
import { fileURLToPath, pathToFileURL } from 'node:url';

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const WASM = process.env.SMOOTHSCROLL_WASM || path.resolve(__dirname, '../../.research/extracted/assets/smoothscroll_core_bg-DtO-eeSG.wasm');
export const DT120 = 1000 / 120;

export class Engine {
  static async create(settings = {}) {
    const e = new Engine();
    await e._load();
    e.newEngine(settings);
    return e;
  }
  async _load() {
    let bytes = fs.readFileSync(WASM);
    // High-resolution input oracle mode: the shipped JS wrapper hardcodes the
    // input-kind byte (arg1+9, i.e. stack offset 21) to 0, so the real WASM
    // normally only runs the "normal wheel" kind. The WASM itself contains the
    // full high-res path (kind=1). Setting SMOOTHSCROLL_HIGHRES=1 patches that
    // constant to 1 in both wasmengine_on_wheel and wasmengine_on_hwheel,
    // letting the oracle exercise the native HighResWheel input path.
    if (process.env.SMOOTHSCROLL_HIGHRES) {
      const pat = Buffer.from('200341003a001520034100360011', 'hex');
      let idx = 0;
      let count = 0;
      while ((idx = bytes.indexOf(pat, idx)) >= 0) {
        if (bytes[idx + 3] !== 0) throw new Error('unexpected high-res patch site');
        bytes[idx + 3] = 1;
        count += 1;
        idx += pat.length;
      }
      if (count !== 2) throw new Error('expected 2 on_*wheel wrappers, patched ' + count);
    }
    const self = this;
    const imports = {
      './smoothscroll_core_bg.js': {
        __wbg___wbindgen_throw_1506f2235d1bdba0: (ptr, len) => { throw new Error('wbindgen_throw: ' + self.readStr(ptr, len)); },
        __wbg_Error_ef53bc310eb298a0: (ptr, len) => new Error(self.readStr(ptr, len)),
      },
    };
    const { instance } = await WebAssembly.instantiate(bytes, imports);
    this.E = instance.exports; this.mem = this.E.memory;
    this.dv = new DataView(this.mem.buffer); this.u8 = new Uint8Array(this.mem.buffer);
    this.dec = new TextDecoder(); this.enc = new TextEncoder();
    return this;
  }
  refresh() { this.dv = new DataView(this.mem.buffer); this.u8 = new Uint8Array(this.mem.buffer); }
  readStr(ptr, len) { return this.dec.decode(new Uint8Array(this.mem.buffer, ptr, len)); }
  allocStr(s) {
    const b = this.enc.encode(s);
    const p = this.E.__wbindgen_export(b.length, 1) >>> 0;
    this.u8 = new Uint8Array(this.mem.buffer); this.u8.set(b, p);
    return [p, b.length];
  }
  stack(n) { return this.E.__wbindgen_add_to_stack_pointer(-n) >>> 0; }
  pop(n) { this.E.__wbindgen_add_to_stack_pointer(n); }
  newEngine(settings = {}) {
    const [p, len] = this.allocStr(JSON.stringify(settings));
    const sp = this.stack(16);
    this.E.wasmengine_new(sp, p, len);
    this.refresh();
    const r = [this.dv.getInt32(sp, true), this.dv.getInt32(sp + 4, true), this.dv.getInt32(sp + 8, true)];
    this.pop(16);
    if (r[2] !== 0) throw new Error('new failed: errptr=' + r[1] + ' flag=' + r[2]);
    this.eng = r[0];
    return this;
  }
  updateSettings(settings = {}) {
    const [p, len] = this.allocStr(JSON.stringify(settings));
    const sp = this.stack(16);
    this.E.wasmengine_update_settings(sp, this.eng, p, len);
    this.refresh();
    const r = [this.dv.getInt32(sp, true), this.dv.getInt32(sp + 4, true)];
    this.pop(16);
    if (r[1] !== 0) throw new Error('update_settings failed: ' + JSON.stringify(r));
    return this;
  }
  wheel(delta, atMs = 0) { this.E.wasmengine_on_wheel(this.eng, delta | 0, +atMs); return this; }
  hwheel(delta, atMs = 0) { this.E.wasmengine_on_hwheel(this.eng, delta | 0, +atMs); return this; }
  reset() { this.E.wasmengine_reset(this.eng); return this; }
  step(dtMs) {
    const sp = this.stack(16);
    this.E.wasmengine_step(sp, this.eng, +dtMs);
    this.refresh();
    const ptr = this.dv.getInt32(sp, true), len = this.dv.getInt32(sp + 4, true);
    this.pop(16);
    const arr = [];
    for (let i = 0; i < len; i++) arr.push(this.dv.getInt32(ptr + i * 4, true));
    this.E.__wbindgen_export3(ptr, len * 4, 4);
    return arr; // [y, x]
  }
  get pending() { return this.E.wasmengine_has_pending_work(this.eng) !== 0; }
  free() { if (this.eng) { this.E.__wbg_wasmengine_free(this.eng, 0); this.eng = 0; } }
  /** Run scenario. events: [{at, delta, axis?:'v'|'h'}] (at in ms). Returns full trace. */
  run(events = [], { dt = DT120, maxMs = 5000, ctxSpan = null } = {}) {
    if (ctxSpan !== null) {
      // Tests only: write the WASM context screen-span factor (ctx+56) that
      // the host normally fills from monitor height / 1080.
      this.dv = new DataView(this.mem.buffer);
      this.dv.setFloat64(this.eng + 1272 + 56, +ctxSpan, true);
    }
    const ev = events.map(e => ({ at: e.at || 0, delta: e.delta | 0, axis: e.axis || 'v' })).sort((a, b) => a.at - b.at);
    let ei = 0, total = [0, 0], firstMs = null, lastMs = null;
    const rows = [], steps = [];
    const n = Math.max(1, Math.ceil(maxMs / dt));
    for (let i = 1; i <= n; i++) {
      const ms = i * dt;
      while (ei < ev.length && ev[ei].at <= ms + 1e-9) {
        const e = ev[ei++]; if (e.axis === 'h') this.hwheel(e.delta, e.at); else this.wheel(e.delta, e.at);
      }
      const out = this.step(dt);
      const y = out[0] ?? 0, x = out[1] ?? 0;
      steps.push([y, x]);
      if (y || x) {
        if (firstMs === null) firstMs = ms;
        lastMs = ms; total[0] += y; total[1] += x;
        rows.push({ i, ms: +ms.toFixed(4), y, x });
      }
      if (ei === ev.length && !this.pending) break;
    }
    return { rows, steps, total, firstMs: firstMs === null ? null : +firstMs.toFixed(4), lastMs: lastMs === null ? null : +lastMs.toFixed(4), pending: this.pending };
  }
}

/** One-shot: fresh engine, run scenario, free. */
export async function run(settings, events, opts) {
  const e = await Engine.create(settings);
  try { return e.run(events, opts); } finally { e.free(); }
}
export const Oracle = Engine;
export default Engine;

if (process.argv[1] && import.meta.url === pathToFileURL(process.argv[1]).href) {
  (async () => {
    const args = process.argv.slice(2);
    let settings = {}, events = [{ at: 0, delta: -120 }], dt = DT120, maxMs = 5000, mode = 'json';
    if (args[0] === '--demo') {
      for (const [name, s] of [['default', {}], ['pulse', { easing_mode: 'Pulse', animation_easing: true, motion_options: { precision: 'unit' } }], ['physics', { motion_options: { physics: true, precision: 'unit' } }], ['adaptive', { motion_options: { adaptive: true, precision: 'unit' } }]]) {
        const r = await run(s, events, { dt, maxMs });
        console.log(name.padEnd(9), 'total', JSON.stringify(r.total), 'first', r.firstMs, 'last', r.lastMs, 'n', r.rows.length, r.rows.slice(0, 8).map(x => `${x.ms}:${x.y}`).join(' '));
      }
      return;
    }
    if (args[0] === '--json') { mode = 'steps'; args.shift(); }
    if (args[0]) settings = JSON.parse(args[0]);
    if (args[1]) events = JSON.parse(args[1]);
    if (args[2]) dt = Number(args[2]);
    if (args[3]) maxMs = Number(args[3]);
    const r = await run(settings, events, { dt, maxMs });
    if (mode === 'steps') console.log(JSON.stringify({ settings, events, dt, ...r }));
    else {
      console.log('total', JSON.stringify(r.total), 'firstMs', r.firstMs, 'lastMs', r.lastMs, 'n', r.rows.length);
      for (const row of r.rows) console.log(`${String(row.i).padStart(4)} ${String(row.ms).padStart(9)}ms  y=${row.y} x=${row.x}`);
    }
  })().catch(e => { console.error(e); process.exit(1); });
}
