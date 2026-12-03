//! M0 benchmark: manifold-rust speed on statue-like meshes.
//! Load STL, weld, fill holes (simple fan), import, cut by plane, drill
//! connector holes, add pegs, export. Same code runs native and in WASM;
//! the caller supplies the clock (ms) and the log sink.

use manifold_rust::linalg::Vec3;
use manifold_rust::manifold::Manifold;
use manifold_rust::types::{BooleanConfig, BooleanEngine, Error, MeshGL};
use std::collections::HashMap;

pub struct Mesh {
    pub v: Vec<[f32; 3]>,
    pub t: Vec<[u32; 3]>,
}

/// Binary STL, welded by exact position.
pub fn load_stl(b: &[u8]) -> Result<Mesh, String> {
    if b.len() < 84 {
        return Err("too short".into());
    }
    let n = u32::from_le_bytes(b[80..84].try_into().unwrap()) as usize;
    if b.len() != 84 + 50 * n {
        return Err("only binary STL".into());
    }
    let mut map: HashMap<[u32; 3], u32> = HashMap::with_capacity(n);
    let mut v = Vec::with_capacity(n / 2);
    let mut t = Vec::with_capacity(n);
    for i in 0..n {
        let r = &b[84 + 50 * i..];
        let mut tri = [0u32; 3];
        for (k, out) in tri.iter_mut().enumerate() {
            let o = 12 + 12 * k;
            let p: [f32; 3] = std::array::from_fn(|j| f32::from_le_bytes(r[o + 4 * j..o + 4 * j + 4].try_into().unwrap()));
            let key = [p[0].to_bits(), p[1].to_bits(), p[2].to_bits()];
            *out = *map.entry(key).or_insert_with(|| {
                v.push(p);
                (v.len() - 1) as u32
            });
        }
        if tri[0] != tri[1] && tri[1] != tri[2] && tri[0] != tri[2] {
            t.push(tri);
        }
    }
    Ok(Mesh { v, t })
}

/// Scale uniformly so the longest side is `size` mm, min corner at origin.
pub fn normalize(m: &mut Mesh, size: f32) {
    let mut lo = [f32::INFINITY; 3];
    let mut hi = [f32::NEG_INFINITY; 3];
    for p in &m.v {
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    let ext = (0..3).map(|k| hi[k] - lo[k]).fold(0.0, f32::max);
    let s = size / ext;
    for p in &mut m.v {
        for k in 0..3 {
            p[k] = (p[k] - lo[k]) * s;
        }
    }
}

/// Close boundary loops with a fan to the loop centroid. Returns holes filled.
pub fn fill_holes(m: &mut Mesh) -> usize {
    let mut half: HashMap<(u32, u32), u32> = HashMap::new();
    for t in &m.t {
        for (a, b) in [(t[0], t[1]), (t[1], t[2]), (t[2], t[0])] {
            *half.entry((a, b)).or_default() += 1;
        }
    }
    // boundary half-edges: a->b with no b->a
    let mut next: HashMap<u32, u32> = HashMap::new();
    for &(a, b) in half.keys() {
        if !half.contains_key(&(b, a)) {
            next.insert(b, a); // fill side walks the reverse direction
        }
    }
    let mut holes = 0;
    while let Some((&s, _)) = next.iter().next() {
        let mut lp = vec![s];
        let mut c = next.remove(&s).unwrap();
        while c != s {
            lp.push(c);
            match next.remove(&c) {
                Some(n) => c = n,
                None => break,
            }
        }
        if lp.len() < 3 {
            continue;
        }
        let mut cen = [0f32; 3];
        for &i in &lp {
            for k in 0..3 {
                cen[k] += m.v[i as usize][k] / lp.len() as f32;
            }
        }
        m.v.push(cen);
        let ci = (m.v.len() - 1) as u32;
        for w in 0..lp.len() {
            m.t.push([lp[w], lp[(w + 1) % lp.len()], ci]);
        }
        holes += 1;
    }
    holes
}

pub fn to_meshgl(m: &Mesh) -> MeshGL {
    MeshGL {
        num_prop: 3,
        vert_properties: m.v.iter().flat_map(|p| p.iter().copied()).collect(),
        tri_verts: m.t.iter().flat_map(|t| t.iter().copied()).collect(),
        ..Default::default()
    }
}

fn v3(x: f64, y: f64, z: f64) -> Vec3 {
    Vec3::new(x, y, z)
}

/// Run the benchmark on one mesh. `now()` returns milliseconds.
pub fn run(name: &str, m: &Mesh, engine: BooleanEngine, now: &dyn Fn() -> f64, log: &mut dyn FnMut(String)) {
    BooleanConfig::set_default_engine(engine);
    let mut t = now();
    let mut lap = |label: &str, extra: String, log: &mut dyn FnMut(String)| {
        let n = now();
        log(format!("{name:>12} {engine:?} {label:<22} {:9.1} ms  {extra}", n - t));
        t = now();
    };
    let gl = to_meshgl(m);
    let mut man = Manifold::from_mesh_gl(&gl);
    let st = man.status();
    lap("import exact", format!("{:?}, {} tris", st, man.num_tri()), log);
    if st != Error::NoError {
        man = Manifold::from_mesh_gl_robust(&gl);
        lap("import robust", format!("{:?}, {} tris", man.status(), man.num_tri()), log);
        if man.status() != Error::NoError {
            return;
        }
    }
    let vol = man.volume();
    let bb = man.bounding_box();
    let (lo, hi) = (bb.min, bb.max);
    let mid = [(lo.x + hi.x) / 2.0, (lo.y + hi.y) / 2.0, (lo.z + hi.z) / 2.0];
    lap("volume+bbox", format!("{:.0} mm3", vol), log);

    let si = man.has_self_intersections();
    lap("self-intersection scan", format!("{si}"), log);

    // horizontal cut at mid height
    let (up, dn) = man.split_by_plane(v3(0.0, 0.0, 1.0), mid[2]);
    lap("split Z mid", format!("{} + {} tris, vol err {:.2e}", up.num_tri(), dn.num_tri(), (up.volume() + dn.volume() - vol) / vol), log);

    // tilted cut through the centre
    let nz = v3(0.3, 0.2, 0.932);
    let off = nz.x * mid[0] + nz.y * mid[1] + nz.z * mid[2];
    let (a, b) = man.split_by_plane(nz, off);
    lap("split tilted", format!("{} + {} tris", a.num_tri(), b.num_tri()), log);

    // 4 dowel holes (d 3.4, 8 mm deep each side) centred on the Z cut, around the centre
    let dx = (hi.x - lo.x) * 0.12;
    let dy = (hi.y - lo.y) * 0.12;
    let spots = [(mid[0] - dx, mid[1] - dy), (mid[0] + dx, mid[1] - dy), (mid[0] - dx, mid[1] + dy), (mid[0] + dx, mid[1] + dy)];
    let holes: Vec<Manifold> = spots.iter().map(|&(x, y)| Manifold::cylinder(16.0, 1.7, 1.7, 32).translate(v3(x, y, mid[2] - 8.0))).collect();
    let cutter = Manifold::batch_boolean(&holes, manifold_rust::types::OpType::Add);
    let up_h = up.difference(&cutter);
    let dn_h = dn.difference(&cutter);
    lap("4 holes both parts", format!("{} + {} tris, removed {:.0} mm3", up_h.num_tri(), dn_h.num_tri(), up.volume() + dn.volume() - up_h.volume() - dn_h.volume()), log);

    // 2 frustum-ish pegs on the lower part (union), 6 mm up into the upper part
    let pegs: Vec<Manifold> = spots[..2].iter().map(|&(x, y)| Manifold::cylinder(6.0, 1.5, 1.3, 32).translate(v3(x, y + dy, mid[2]))).collect();
    let pg = Manifold::batch_boolean(&pegs, manifold_rust::types::OpType::Add);
    let dn_p = dn_h.union(&pg);
    lap("2 pegs union", format!("{} tris", dn_p.num_tri()), log);

    let g1 = up_h.get_mesh_gl(0);
    let g2 = dn_p.get_mesh_gl(0);
    lap("export meshes", format!("{} + {} tris", g1.num_tri(), g2.num_tri()), log);
}
