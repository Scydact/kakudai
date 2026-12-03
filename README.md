# kakudai

Split large statue-like 3D models into printer-sized parts with connectors (pins, pegs), in Rust,
for the browser (WASM), command line and desktop.

Status: M1 (load, repair, scale, axis-only split, outputs). See `docs/RESEARCH.md`,
`docs/M0_BENCHMARK.md` and `docs/M1.md`.

## Use
```
cargo run --release -p kakudai -- split MODEL.stl --size 400 --printer "Bambu Lab P1S"
cargo run --release -p kakudai -- split MODEL.ply --units m --bed 220x220x250 -o out/
cargo run --release -p kakudai -- printers bambu
```
Inputs: STL, OBJ, PLY, 3MF. Outputs: `parts/*.stl`, `plates/*.3mf`, `project.3mf` (Bambu Studio /
OrcaSlicer, with a printer), `assembly.txt`, `report.json`, `settings.json`.

Some modules are copied from [revit2print](https://github.com/Scydact/revit2print) (same author and
license): STL reader, printer list, 3MF writer, ZIP writer, plate packing.

## Benchmark
```
cargo run --release -p kakudai-bench -- MODEL.stl              # Exact and Auto engines
cargo run --release -p kakudai-bench --features parallel -- --engine exact MODEL.stl
cargo build --release -p kakudai-bench-wasm --target wasm32-unknown-unknown
wasm-bindgen --target nodejs --out-dir bench-out/wasm target/wasm32-unknown-unknown/release/kakudai_bench_wasm.wasm
node crates/bench-wasm/run.mjs exact MODEL.stl
```

License: AGPL-3.0-or-later.
