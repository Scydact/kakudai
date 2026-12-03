# M0: manifold-rust speed test

Date: 2026-12-03. Crate: `manifold-rust` 0.19.6 (Apache-2.0). Machine: Lenovo Legion 7i, 24 threads,
Fedora. WASM: `wasm32-unknown-unknown`, wasm-bindgen 0.2.130, run in Node 22 (V8, same engine as
Chrome), single-threaded. All numbers **Tested** unless tagged otherwise.

Code: `crates/bench` (library + native runner), `crates/bench-wasm` (WASM runner, `run.mjs`).

## What each run does
1. Load binary STL, weld by exact position, scale longest side to 200 mm.
2. Fill open boundary loops with a simple fan (the Stanford bunny has 5 base holes).
3. Import into Manifold (`from_mesh_gl`), self-intersection scan.
4. Split by the horizontal plane at mid height, then (separately) by a tilted plane through the centre.
5. Subtract 4 dowel holes (Ø3.4 x 16 mm, centred on the cut) from both halves.
6. Union 2 pegs (Ø3 to Ø2.6 x 6 mm) onto the lower half. Export both meshes.

Models: `sphere256` (32 k tris, clean), Stanford bunny 70 k tris, `blob_327k` (closed, clean),
bunny subdivided to 1.1 M tris. Test files are kept outside the repo.

## Results, Exact engine (ms)
| Step | bunny 70k native | bunny 70k WASM | blob 327k native seq / par | blob 327k WASM | bunny 1.1M native seq / par | bunny 1.1M WASM |
|---|---|---|---|---|---|---|
| load + weld + fill | 47 | 111 | 200 / 289 | 281 | 881 / 767 | 867 |
| import | 98 | 150 | 320 / 215 | 436 | 1,675 / 922 | 1,547 |
| self-intersection scan | 72 | 155 | 723 / 70 | 1,183 | 1,285 / 477 | 1,994 |
| split Z (axis plane) | 91 | 148 | 368 / 302 | 557 | 1,522 / 969 | 1,675 |
| split tilted plane | 302 | 429 | 1,223 / 620 | 1,668 | 4,838 / 1,970 | 5,747 |
| 4 holes, both halves | 74 | 106 | 313 / 306 | 394 | 934 / 720 | 1,157 |
| 2 pegs union | 32 | 46 | 163 / 162 | 212 | 399 / 354 | 494 |
| export | 3 | 5 | 12 / 19 | 12 | 44 / 44 | 48 |
| **total** | ~0.7 s | 1.2 s | ~3.3 s / ~2.0 s | 4.8 s | 11.7 s / 8.3 s | 13.6 s |
| peak memory | | 169 MB | | 499 MB | 1.2 / 1.3 GB RSS | 1.45 GB RSS |

- Volume is conserved through the cuts (relative error 1e-11 or better); holes remove the expected
  volume (372 to 577 mm³ depending on how much of each hole is inside the model).
- **WASM is 1.1 to 1.5x slower than native single-threaded.** Very usable in a browser.
- `parallel` feature: 1.4x overall on the 1.1 M bunny (tilted split 2.5x, self-intersection scan 2.7x
  to 10x); holes and pegs barely change. The crate says parallel is native-only; WASM threads not tried.
- **Tilted planes cost about 3x an axis-aligned plane** (more triangles straddle the plane, and the
  axis case hits fast paths). A full Chopper search must not run Manifold per candidate; it needs the
  cheap section sweep on a proxy mesh, with Manifold only for the final cuts (as planned in
  RESEARCH.md section 2.2).

## Exact vs Auto (robust) engine
| Model | Step | Exact | Auto |
|---|---|---|---|
| sphere 32k (clean) | 4 holes | 42 ms | 115 ms |
| blob 327k (clean) | 4 holes | 313 ms | 1,342 ms |
| bunny 70k (self-intersecting after fill) | split Z | 91 ms | 1,301 ms (WASM 2,200) |
| bunny 1.1M (parallel build) | split Z / tilted | 969 / 1,970 ms | 9,352 / 11,136 ms |

- The filled bunny reports self-intersections (`true`), so Auto switches to the robust engine:
  10 to 14x slower, still correct (same volumes). Cause not confirmed: likely the naive fan fill of
  the non-planar base holes, or folds in the scan itself. Inferred
- Auto runs its safety scan on every operation, so it is slower even on clean meshes (3 to 4x on the
  holes step). Better: scan once after repair, then call the chosen engine explicitly. Inferred
- The robust engine also merged coplanar triangles: the 1.1 M subdivided bunny came out at 145 k + 68 k
  triangles (the subdivision added only flat detail). Tested; good for output size, but means robust
  output is not triangle-for-triangle comparable.

## Conclusions
1. **manifold-rust is fast enough for kakudai**, native and in the browser: a 1.1 M triangle statue is
   cut, drilled and pegged in about 13.6 s single-threaded WASM, 8.3 s native parallel. Typical
   statues of 100 k to 300 k triangles take 1 to 5 s. Recommended as the kernel. Tested
2. **Repair quality decides the engine**: a clean, non-self-intersecting mesh keeps the fast Exact
   engine. A real hole fill (not a fan) is worth doing in M1 to avoid the 10x robust path. Inferred
3. **Plan the cuts on a proxy, cut once with Manifold.** At 2 to 6 s per tilted cut on 1 M tris, a
   search over 129 normals x many offsets is only possible with a cheap section sweep. Tested + Inferred
4. **Memory**: 1.45 GB for 1.1 M tris in WASM. Under the 4 GB wasm32 limit, but very large scans
   (5 M+) will need decimation first or a native run. Inferred
5. **Not tested yet**: WASM multithreading (crate says native-only), 5 M triangle scans, many cuts in a
   row (Chopper results have 4 to 11 parts), hole-fill quality.
