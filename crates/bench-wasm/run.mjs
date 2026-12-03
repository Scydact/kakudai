// node crates/bench-wasm/run.mjs ENGINE FILE.stl...
import { createRequire } from 'node:module';
import { readFileSync } from 'node:fs';
import { basename } from 'node:path';
const require = createRequire(import.meta.url);
const w = require('../../bench-out/wasm/kakudai_bench_wasm.js');
const [engine, ...files] = process.argv.slice(2);
for (const f of files) {
  const t = performance.now();
  process.stdout.write(w.bench_stl(basename(f, '.stl'), readFileSync(f), engine));
  console.log(`   total ${(performance.now() - t).toFixed(0)} ms, rss ${(process.memoryUsage().rss / 1e6).toFixed(0)} MB`);
}
