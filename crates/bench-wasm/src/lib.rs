//! WASM runner for the M0 benchmark (single-threaded).
use kakudai_bench::*;
use manifold_rust::types::BooleanEngine;
use wasm_bindgen::prelude::*;

#[wasm_bindgen]
pub fn bench_stl(name: &str, stl: &[u8], engine: &str) -> String {
    let now = || js_sys::Date::now();
    let mut out = String::new();
    let t = now();
    let mut m = match load_stl(stl) {
        Ok(m) => m,
        Err(e) => return e,
    };
    normalize(&mut m, 200.0);
    let h = fill_holes(&mut m);
    out += &format!("{name:>12} load+weld+fill {:9.1} ms  {} verts, {} tris, {h} holes filled\n", now() - t, m.v.len(), m.t.len());
    let e = match engine { "auto" => BooleanEngine::Auto, "robust" => BooleanEngine::Robust, _ => BooleanEngine::Exact };
    let mut log = |s: String| { out.push_str(&s); out.push('\n'); };
    run(name, &m, e, &now, &mut log);
    out
}
