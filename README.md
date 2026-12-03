# kakudai

Split large statue-like 3D models into printer-sized parts with connectors (pins, pegs), in Rust,
for the browser (WASM), command line and desktop.

Status: research and M0 (geometry kernel benchmark). See `docs/RESEARCH.md` and `docs/M0_BENCHMARK.md`.

## Benchmark
```
cargo run --release -p kakudai-bench -- MODEL.stl              # Exact and Auto engines
cargo run --release -p kakudai-bench --features parallel -- --engine exact MODEL.stl
cargo build --release -p kakudai-bench-wasm --target wasm32-unknown-unknown
wasm-bindgen --target nodejs --out-dir bench-out/wasm target/wasm32-unknown-unknown/release/kakudai_bench_wasm.wasm
node crates/bench-wasm/run.mjs exact MODEL.stl
```

License: AGPL-3.0-or-later.
