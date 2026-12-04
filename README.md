# kakudai

Split large statue-like 3D models into printer-sized parts with connectors (pins, pegs), in Rust,
for the browser (WASM), command line and desktop.

Status: all milestones done; latest round in `docs/M6.md` (view cube, square/hex pegs, scale,
tape measure, search fix).
Earlier steps: See `docs/RESEARCH.md`, `docs/M0_BENCHMARK.md`, `docs/M1.md`,
`docs/M2.md` (connectors), `docs/M3.md` (search) and `docs/ORIENT.md` (orientation crate).

## Browser app
```
./build_web.sh            # WASM into web/pkg (needs wasm-bindgen CLI 0.2.130)
python3 tools/serve.py    # http://localhost:8077
```
Drop a model, set the size and printer, Split, Download ZIP. Desktop browsers with WebGL.

## Desktop app
`kakudai-desktop` embeds the web app, serves it locally and opens your browser; splits run natively
(all threads, no WebAssembly memory limit). See `docs/DESKTOP.md`.

## Command line
```
cargo run --release -p kakudai -- split MODEL.stl --size 400 --printer "Bambu Lab P1S"
cargo run --release -p kakudai -- split MODEL.ply --units m --bed 220x220x250 -o out/
cargo run --release -p kakudai -- printers bambu
cargo run --release -p kakudai --features parallel -- split MODEL.stl --size 400   # multithreaded search
```
Cuts are chosen by a Chopper-style beam search by default (`--fast` for even axis cuts).
Connectors: dowel pins by default (`--connector plug|lip|none`, `--pin MM`, `--peg-shape
round|square|hex`); thin shells such as
car bodies: `--shell` (lap joint lips, 100% infill and 4 walls at joints in the project 3MF),
see `docs/SHELLS.md`. Resin: `--hollow MM` (drain and vent holes where a cavity stays closed),
see `docs/M5.md`.
Inputs: STL, OBJ, PLY, 3MF. Outputs: `parts/*.stl`, `plates/*.3mf`, `project.3mf` (Bambu Studio /
OrcaSlicer, with a printer), `assembly.txt`, `report.json`, `settings.json`.

Example model: **Spot** by Keenan Crane, released into the public domain
(`crates/core/assets/spot/README.txt`), smoothed and refined by kakudai.

Some modules are copied from [revit2print](https://github.com/Scydact/revit2print) (same author and
license): STL reader, printer list, 3MF writer, ZIP writer, plate packing, BVH.
`crates/orient` (no dependencies) is meant for reuse by revit2print.

## Benchmark
```
cargo run --release -p kakudai-bench -- MODEL.stl              # Exact and Auto engines
cargo run --release -p kakudai-bench --features parallel -- --engine exact MODEL.stl
cargo build --release -p kakudai-bench-wasm --target wasm32-unknown-unknown
wasm-bindgen --target nodejs --out-dir bench-out/wasm target/wasm32-unknown-unknown/release/kakudai_bench_wasm.wasm
node crates/bench-wasm/run.mjs exact MODEL.stl
```

License: AGPL-3.0-or-later.
