//! Manifold import (engine chosen once) and the axis-only automatic split:
//! a BSP of axis-aligned cuts, always cutting the part that misses the bed
//! the most, until every part fits the print volume in some axis-aligned
//! orientation. The assembly order is the reverse of the cut order.

use crate::mesh::Mesh;
use manifold_rust::linalg::Vec3;
use manifold_rust::manifold::Manifold;
use manifold_rust::types::{BooleanEngine, Error, MeshGL};
use serde::Serialize;

#[derive(Clone, Debug, Serialize)]
pub struct KernelReport {
    pub import: String,
    pub self_intersections: bool,
    pub engine: String,
    pub volume_mm3: f64,
}

pub struct Solid {
    pub man: Manifold,
    pub engine: BooleanEngine,
    pub report: KernelReport,
}

pub fn to_meshgl(m: &Mesh) -> MeshGL {
    MeshGL {
        num_prop: 3,
        vert_properties: m.v.iter().flat_map(|p| p.iter().copied()).collect(),
        tri_verts: m.t.iter().flat_map(|t| t.iter().copied()).collect(),
        ..Default::default()
    }
}

pub fn from_manifold(man: &Manifold) -> Mesh {
    let g = man.get_mesh_gl(0);
    let np = g.num_prop as usize;
    Mesh {
        v: g.vert_properties.chunks_exact(np).map(|c| [c[0], c[1], c[2]]).collect(),
        t: g.tri_verts.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect(),
    }
}

/// Import into Manifold. Strict import first; a mesh that is not a clean
/// 2-manifold goes through the robust import. The self-intersection scan runs
/// once here and picks the engine for every later boolean: Exact for a clean
/// mesh (fast), Robust otherwise (about 10x slower, still correct).
/// `self_intersecting`: result of the repair scan (`repair::self_intersections`),
/// which replaces Manifold's own scan (3x faster on 1 M triangles, Tested).
pub fn import(m: &Mesh, self_intersecting: bool) -> Result<Solid, String> {
    let gl = to_meshgl(m);
    let mut man = Manifold::from_mesh_gl(&gl);
    let mut import = "exact".to_string();
    let mut robust = false;
    if man.status() != Error::NoError {
        import = format!("robust (strict import failed: {:?})", man.status());
        man = Manifold::from_mesh_gl_robust(&gl);
        robust = true;
        if man.status() != Error::NoError {
            return Err(format!("the mesh could not be imported as a solid: {:?}", man.status()));
        }
    }
    let si = self_intersecting;
    let engine = if robust || si { BooleanEngine::Robust } else { BooleanEngine::Exact };
    let volume_mm3 = man.volume();
    Ok(Solid { man, engine, report: KernelReport { import, self_intersections: si, engine: format!("{engine:?}"), volume_mm3 } })
}

/// Fits the box `bed` (W, D, H) in some axis-aligned orientation.
pub fn fits(size: [f64; 3], bed: [f64; 3]) -> bool {
    let mut s = size;
    let mut b = bed;
    s.sort_by(|a, b| b.partial_cmp(a).unwrap());
    b.sort_by(|a, b| b.partial_cmp(a).unwrap());
    (0..3).all(|k| s[k] <= b[k] + 1e-9)
}

/// How much the part misses the bed: max over sorted extents of extent/bed,
/// with the axis that needs cutting and how many pieces it needs along it.
fn overflow(size: [f64; 3], bed: [f64; 3]) -> (f64, usize, usize) {
    let mut ax = [0usize, 1, 2];
    ax.sort_by(|&a, &b| size[b].partial_cmp(&size[a]).unwrap());
    let mut b = bed;
    b.sort_by(|a, b| b.partial_cmp(a).unwrap());
    let (mut worst, mut axis, mut k) = (0.0, ax[0], 1);
    for i in 0..3 {
        let r = size[ax[i]] / b[i];
        if r > worst {
            worst = r;
            axis = ax[i];
            k = (r - 1e-9).ceil().max(1.0) as usize;
        }
    }
    (worst, axis, k)
}

#[derive(Clone, Debug, Serialize)]
pub struct Cut {
    /// 1-based, in the order the cuts were made
    pub index: usize,
    pub axis: char,
    /// plane position along the axis, mm in scaled model coordinates
    pub at_mm: f64,
    /// node ids: the part that was cut, and its two halves (below, above)
    pub parent: usize,
    pub below: usize,
    pub above: usize,
}

pub struct Split {
    /// final parts: (node id, solid)
    pub parts: Vec<(usize, Manifold)>,
    pub cuts: Vec<Cut>,
    pub warnings: Vec<String>,
}

fn bbox(m: &Manifold) -> ([f64; 3], [f64; 3]) {
    let b = m.bounding_box();
    ([b.min.x, b.min.y, b.min.z], [b.max.x, b.max.y, b.max.z])
}

pub fn size_of(m: &Manifold) -> [f64; 3] {
    let (lo, hi) = bbox(m);
    [0, 1, 2].map(|k| hi[k] - lo[k])
}

/// Split `solid` until every part fits `bed` (already shrunk by any margin).
/// `log` gets one line per cut.
pub fn split_axis(solid: &Manifold, engine: BooleanEngine, bed: [f64; 3], max_parts: usize, log: &mut dyn FnMut(String)) -> Result<Split, String> {
    let mut parts: Vec<(usize, Manifold)> = vec![(0, solid.clone())];
    let mut cuts = vec![];
    let mut warnings = vec![];
    let mut next_id = 1;
    loop {
        // part that misses the bed the most
        let mut worst: Option<(usize, f64, usize, usize)> = None;
        for (i, (_, m)) in parts.iter().enumerate() {
            let s = size_of(m);
            if fits(s, bed) {
                continue;
            }
            let (r, axis, k) = overflow(s, bed);
            if worst.is_none_or(|w| r > w.1) {
                worst = Some((i, r, axis, k));
            }
        }
        let Some((i, _, axis, k)) = worst else { break };
        if parts.len() >= max_parts {
            return Err(format!("more than {max_parts} parts needed; use a smaller size or a bigger printer"));
        }
        let (id, m) = parts.swap_remove(i);
        let (lo, hi) = bbox(&m);
        // k pieces along the axis: cut so the halves take floor(k/2) and ceil(k/2) pieces
        let at = lo[axis] + (hi[axis] - lo[axis]) * (k / 2) as f64 / k as f64;
        let (below, above) = cut_axis(&m, engine, axis, at);
        let name = ['X', 'Y', 'Z'][axis];
        if below.is_empty() || above.is_empty() {
            return Err(format!("cut {name} = {at:.1} mm left an empty side (status {:?} / {:?})", below.status(), above.status()));
        }
        let (b_id, a_id) = (next_id, next_id + 1);
        next_id += 2;
        log(format!("cut {} along {name} at {at:.1} mm: {} + {} triangles", cuts.len() + 1, below.num_tri(), above.num_tri()));
        cuts.push(Cut { index: cuts.len() + 1, axis: name, at_mm: at, parent: id, below: b_id, above: a_id });
        parts.push((b_id, below));
        parts.push((a_id, above));
    }
    for (id, m) in &parts {
        if m.status() != Error::NoError {
            warnings.push(format!("node {id}: kernel status {:?}", m.status()));
        }
    }
    Ok(Split { parts, cuts, warnings })
}

/// (below, above) of the plane axis = at.
pub fn cut_axis(m: &Manifold, engine: BooleanEngine, axis: usize, at: f64) -> (Manifold, Manifold) {
    let (lo, hi) = bbox(m);
    let pad = 1.0 + (0..3).map(|k| hi[k] - lo[k]).fold(0.0, f64::max);
    let mut bmin = lo.map(|x| x - pad);
    let mut bmax = hi.map(|x| x + pad);
    bmax[axis] = at;
    bmin[axis] = lo[axis] - pad;
    let size = Vec3::new(bmax[0] - bmin[0], bmax[1] - bmin[1], bmax[2] - bmin[2]);
    let cutter = Manifold::cube(size, false).translate(Vec3::new(bmin[0], bmin[1], bmin[2]));
    (m.intersection_with_engine(&cutter, engine), m.difference_with_engine(&cutter, engine))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fit_rules() {
        assert!(fits([300.0, 100.0, 50.0], [256.0, 256.0, 320.0])); // laid on its side
        assert!(!fits([300.0, 300.0, 50.0], [256.0, 256.0, 320.0]));
        let (_, axis, k) = overflow([600.0, 100.0, 100.0], [256.0, 256.0, 256.0]);
        assert_eq!((axis, k), (0, 3));
    }

    #[test]
    fn long_bar_three_parts() {
        let bar = Manifold::cube(Vec3::new(600.0, 40.0, 40.0), false);
        let s = split_axis(&bar, BooleanEngine::Exact, [250.0, 250.0, 250.0], 50, &mut |_| {}).unwrap();
        assert_eq!(s.parts.len(), 3);
        let v: f64 = s.parts.iter().map(|(_, m)| m.volume()).sum();
        assert!((v - 600.0 * 1600.0).abs() < 1e-6);
        assert!(s.parts.iter().all(|(_, m)| fits(size_of(m), [250.0; 3])));
    }
}
