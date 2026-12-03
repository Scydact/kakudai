//! Native runner: kakudai-bench [--engine exact|auto|robust] FILE.stl... (also "sphere:N" for a UV sphere)
use kakudai_bench::*;
use manifold_rust::manifold::Manifold;
use manifold_rust::types::BooleanEngine;
use std::time::Instant;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut engines = vec![BooleanEngine::Exact, BooleanEngine::Auto];
    let mut files = vec![];
    let mut i = 0;
    while i < args.len() {
        if args[i] == "--engine" {
            engines = match args[i + 1].as_str() {
                "exact" => vec![BooleanEngine::Exact],
                "auto" => vec![BooleanEngine::Auto],
                "robust" => vec![BooleanEngine::Robust],
                _ => panic!("engine"),
            };
            i += 1;
        } else {
            files.push(args[i].clone());
        }
        i += 1;
    }
    let t0 = Instant::now();
    let now = || t0.elapsed().as_secs_f64() * 1000.0;
    let mut log = |s: String| println!("{s}");
    println!("build: {}", if cfg!(feature = "parallel") { "parallel" } else { "sequential" });
    for f in &files {
        let (name, m) = if let Some(n) = f.strip_prefix("sphere:") {
            let segs: i32 = n.parse().unwrap();
            let g = Manifold::sphere(100.0, segs).get_mesh_gl(0);
            let v = g.vert_properties.chunks(g.num_prop as usize).map(|c| [c[0], c[1], c[2]]).collect();
            let t = g.tri_verts.chunks(3).map(|c| [c[0], c[1], c[2]]).collect();
            let mut m = Mesh { v, t };
            normalize(&mut m, 200.0);
            (format!("sphere{segs}"), m)
        } else {
            let t = Instant::now();
            let b = std::fs::read(f).unwrap();
            let mut m = load_stl(&b).unwrap();
            normalize(&mut m, 200.0);
            let h = fill_holes(&mut m);
            let name = std::path::Path::new(f).file_stem().unwrap().to_string_lossy().to_string();
            println!("{name:>12} load+weld+fill {:9.1} ms  {} verts, {} tris, {h} holes filled", t.elapsed().as_secs_f64() * 1000.0, m.v.len(), m.t.len());
            (name, m)
        };
        for &e in &engines {
            run(&name, &m, e, &now, &mut log);
        }
    }
}
