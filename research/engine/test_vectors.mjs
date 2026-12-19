#!/usr/bin/env node
// Verify every golden vector in vectors.json against the real WASM oracle.
// Usage: node research/engine/test_vectors.mjs [--verbose]
import fs from 'node:fs';
import { fileURLToPath } from 'node:url';
import path from 'node:path';
import { Engine } from './oracle.js';
const __dirname = path.dirname(fileURLToPath(import.meta.url));
const data = JSON.parse(fs.readFileSync(path.join(__dirname, 'vectors.json'), 'utf8'));
const verbose = process.argv.includes('--verbose');
let pass = 0;
const fails = [];
for (const v of data.vectors) {
  const e = await Engine.create(v.settings);
  const ev = v.events.map(x => ({ at: x.at || 0, delta: x.delta, axis: x.axis || 'v' })).sort((a, b) => a.at - b.at);
  const steps = [];
  let ei = 0, total = [0, 0], firstMs = null, lastMs = null;
  const n = Math.max(1, Math.ceil(v.maxMs / v.dt));
  try {
    for (let i = 1; i <= n; i++) {
      const ms = i * v.dt;
      while (ei < ev.length && ev[ei].at <= ms + 1e-9) { const x = ev[ei++]; if (x.axis === 'h') e.hwheel(x.delta, x.at); else e.wheel(x.delta, x.at); }
      const out = e.step(v.dt); const y = out[0] ?? 0, x = out[1] ?? 0; steps.push([y, x]);
      if (y || x) { if (firstMs === null) firstMs = ms; lastMs = ms; total[0] += y; total[1] += x; }
      if (ei === ev.length && !e.pending) break;
    }
  } finally { e.free(); }
  const ex = v.expected;
  const ok = JSON.stringify(steps) === JSON.stringify(ex.steps) && total[0] === ex.total[0] && total[1] === ex.total[1];
  if (ok) pass++; else fails.push(v.id);
  if (verbose) console.log((ok ? 'PASS ' : 'FAIL ') + v.id + (ok ? '' : ` got total ${JSON.stringify(total)} last ${lastMs?.toFixed(2)} vs exp ${JSON.stringify(ex.total)} last ${ex.lastMs}`));
}
console.log(`${pass}/${data.vectors.length} vectors reproduce exactly` + (fails.length ? `; FAILED: ${fails.join(', ')}` : ''));
process.exit(fails.length ? 1 : 0);
