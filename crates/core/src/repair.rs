//! Mesh repair before cutting: drop degenerate and duplicate faces, orient
//! faces consistently and outward, fill holes, report what was done.
//! Repair is kept minimal and local: existing vertices never move.
//!
//! Hole fill: minimal-area triangulation by dynamic programming over the
//! boundary loop (Liepa 2003, area weight only) for loops up to
//! `DP_MAX` edges; bigger loops are projected on their best-fit plane and ear
//! clipped (scan bases are close to planar). A centroid fan is the last resort.

use crate::mesh::{cross, d, dot, norm, sub, tri_area, Mesh};
use serde::Serialize;
use std::collections::HashMap;

const DP_MAX: usize = 1000;

#[derive(Clone, Debug, Serialize)]
pub struct Hole {
    pub edges: usize,
    pub method: &'static str,
    pub area_mm2: f64,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct RepairReport {
    pub input_triangles: usize,
    pub input_vertices: usize,
    pub degenerate_removed: usize,
    pub duplicates_removed: usize,
    pub zero_area: usize,
    pub non_manifold_edges: usize,
    pub flipped: usize,
    pub non_orientable_edges: usize,
    pub components: usize,
    pub components_inverted: usize,
    pub holes: Vec<Hole>,
    pub open_edges_left: usize,
    pub output_triangles: usize,
    /// face pairs that cross each other after repair (counted up to 1000)
    pub self_intersecting_pairs: usize,
    /// a few crossing spots (face centroids, mm) to show the user
    pub self_intersection_at: Vec<[f32; 3]>,
    pub warnings: Vec<String>,
}

impl RepairReport {
    pub fn closed(&self) -> bool {
        self.open_edges_left == 0 && self.non_manifold_edges == 0
    }
}

fn ekey(a: u32, b: u32) -> (u32, u32) {
    if a < b {
        (a, b)
    } else {
        (b, a)
    }
}

/// Undirected edge -> faces using it.
fn edge_faces(t: &[[u32; 3]]) -> HashMap<(u32, u32), Vec<u32>> {
    let mut m: HashMap<(u32, u32), Vec<u32>> = HashMap::with_capacity(t.len() * 3 / 2);
    for (i, f) in t.iter().enumerate() {
        for k in 0..3 {
            m.entry(ekey(f[k], f[(k + 1) % 3])).or_default().push(i as u32);
        }
    }
    m
}

/// True if face `f` contains the directed edge a->b.
fn has_dir(f: &[u32; 3], a: u32, b: u32) -> bool {
    (0..3).any(|k| f[k] == a && f[(k + 1) % 3] == b)
}

pub fn repair(m: &mut Mesh) -> RepairReport {
    let mut r = RepairReport { input_triangles: m.t.len(), input_vertices: m.v.len(), ..Default::default() };

    // 1. degenerate (repeated index) and duplicate faces
    let n0 = m.t.len();
    m.t.retain(|f| f[0] != f[1] && f[1] != f[2] && f[2] != f[0]);
    r.degenerate_removed = n0 - m.t.len();
    let mut seen = std::collections::HashSet::with_capacity(m.t.len());
    let n1 = m.t.len();
    m.t.retain(|f| {
        let mut k = *f;
        k.sort_unstable();
        seen.insert(k)
    });
    r.duplicates_removed = n1 - m.t.len();
    let (lo, hi) = m.bounds();
    let diag = norm(sub(hi, lo));
    let eps_area = 1e-12 * diag * diag;
    r.zero_area = m.t.iter().filter(|f| tri_area(m, f) <= eps_area).count();

    // 2. orient each component consistently (BFS over 2-face edges)
    let ef = edge_faces(&m.t);
    r.non_manifold_edges = ef.values().filter(|v| v.len() > 2).count();
    let nf = m.t.len();
    let mut comp = vec![u32::MAX; nf];
    let mut flip = vec![false; nf];
    let mut ncomp = 0u32;
    let mut stack = vec![];
    for s in 0..nf {
        if comp[s] != u32::MAX {
            continue;
        }
        comp[s] = ncomp;
        stack.push(s as u32);
        while let Some(f) = stack.pop() {
            let tf = m.t[f as usize];
            for k in 0..3 {
                let (a, b) = (tf[k], tf[(k + 1) % 3]);
                let fs = &ef[&ekey(a, b)];
                if fs.len() != 2 {
                    continue;
                }
                let g = if fs[0] == f { fs[1] } else { fs[0] };
                // consistent when g has b->a
                let ok = has_dir(&m.t[g as usize], b, a);
                if comp[g as usize] == u32::MAX {
                    comp[g as usize] = ncomp;
                    if !ok {
                        let tg = &mut m.t[g as usize];
                        tg.swap(1, 2);
                        flip[g as usize] = true;
                    }
                    stack.push(g);
                } else if !ok {
                    r.non_orientable_edges += 1;
                }
            }
        }
        ncomp += 1;
    }
    r.components = ncomp as usize;
    if r.non_orientable_edges > 0 {
        r.non_orientable_edges /= 2; // counted from both faces
        r.warnings.push(format!("{} edges could not be oriented consistently (non-orientable or folded surface)", r.non_orientable_edges));
    }

    // 3. fill holes
    // same edge map: orientation flips keep each face's vertex set
    let n_input_faces = m.t.len();
    // filler polygon walks each boundary half-edge a->b backwards: next[b] = a
    let mut next: HashMap<u32, Vec<u32>> = HashMap::new();
    let mut loop_comp: HashMap<u32, u32> = HashMap::new();
    for (&(a, b), fs) in &ef {
        if fs.len() != 1 {
            continue;
        }
        let f = &m.t[fs[0] as usize];
        let (x, y) = if has_dir(f, a, b) { (a, b) } else { (b, a) };
        next.entry(y).or_default().push(x);
        loop_comp.insert(y, comp[fs[0] as usize]);
    }
    let mut fill_comp: Vec<u32> = vec![];
    let mut loops: Vec<Vec<u32>> = vec![];
    let mut starts: Vec<u32> = next.keys().copied().collect();
    starts.sort_unstable();
    for s in starts {
        while next.get(&s).is_some_and(|v| !v.is_empty()) {
            let mut lp = vec![s];
            let mut c = next.get_mut(&s).unwrap().pop().unwrap();
            let mut ok = true;
            while c != s {
                lp.push(c);
                match next.get_mut(&c).and_then(|v| v.pop()) {
                    Some(n) => c = n,
                    None => {
                        ok = false;
                        break;
                    }
                }
                if lp.len() > m.v.len() {
                    ok = false;
                    break;
                }
            }
            if ok && lp.len() >= 3 {
                loops.push(lp);
            } else {
                r.warnings.push(format!("open boundary of {} edges is not a closed loop; left open", lp.len()));
            }
        }
    }
    let mut edges: std::collections::HashSet<(u32, u32)> = ef.keys().copied().collect();
    for lp in loops {
        let c = loop_comp.get(&lp[0]).copied().unwrap_or(0);
        let (tris, method) = fill_loop(m, &lp, &edges);
        for t in &tris {
            for k in 0..3 {
                edges.insert(ekey(t[k], t[(k + 1) % 3]));
            }
        }
        let area: f64 = tris.iter().map(|t| tri_area(m, t)).sum();
        r.holes.push(Hole { edges: lp.len(), method, area_mm2: area });
        for t in tris {
            m.t.push(t);
            fill_comp.push(c);
        }
    }
    comp.extend(fill_comp);

    // 4. outward orientation per component (signed volume)
    let mut vol = vec![0f64; ncomp as usize];
    for (i, f) in m.t.iter().enumerate() {
        let [a, b, c] = f.map(|j| d(m.v[j as usize]));
        vol[comp[i] as usize] += dot(a, cross(b, c));
    }
    for (i, f) in m.t.iter_mut().enumerate() {
        if vol[comp[i] as usize] < 0.0 {
            f.swap(1, 2);
        }
    }
    // faces whose final orientation differs from the input
    r.flipped = flip.iter().enumerate().filter(|&(i, &fl)| fl != (vol[comp[i] as usize] < 0.0)).count();
    r.components_inverted = vol.iter().filter(|&&v| v < 0.0).count();

    // edge counts = input map + fill triangles
    let mut fill_use: HashMap<(u32, u32), usize> = HashMap::new();
    for f in &m.t[n_input_faces..] {
        for k in 0..3 {
            *fill_use.entry(ekey(f[k], f[(k + 1) % 3])).or_default() += 1;
        }
    }
    let count = |k: &(u32, u32), base: usize| base + fill_use.get(k).copied().unwrap_or(0);
    r.open_edges_left = ef.iter().filter(|(k, v)| count(k, v.len()) == 1).count() + fill_use.iter().filter(|(k, &u)| !ef.contains_key(k) && u == 1).count();
    r.non_manifold_edges = ef.iter().filter(|(k, v)| count(k, v.len()) > 2).count() + fill_use.iter().filter(|(k, &u)| !ef.contains_key(k) && u > 2).count();
    r.output_triangles = m.t.len();
    let si = self_intersections(m, 1000);
    r.self_intersecting_pairs = si.len();
    r.self_intersection_at = si.iter().take(20).map(|(a, _)| {
        let p = m.t[*a as usize].map(|j| m.v[j as usize]);
        [0, 1, 2].map(|k| (p[0][k] + p[1][k] + p[2][k]) / 3.0)
    }).collect();
    if !si.is_empty() {
        r.warnings.push(format!("{}{} face pairs cross each other", si.len(), if si.len() >= 1000 { "+" } else { "" }));
    }
    if r.open_edges_left > 0 {
        r.warnings.push(format!("{} open edges left after hole filling", r.open_edges_left));
    }
    if r.non_manifold_edges > 0 {
        r.warnings.push(format!("{} non-manifold edges (more than 2 faces)", r.non_manifold_edges));
    }
    if r.zero_area > 0 {
        r.warnings.push(format!("{} zero-area triangles", r.zero_area));
    }
    r
}

/// Surface faces near a loop (bounding boxes overlap the loop box grown by 10%).
fn near_faces(m: &Mesh, l: &[u32]) -> Vec<[[f64; 3]; 3]> {
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    for &i in l {
        let p = d(m.v[i as usize]);
        for k in 0..3 {
            lo[k] = lo[k].min(p[k]);
            hi[k] = hi[k].max(p[k]);
        }
    }
    let g = 0.1 * norm(sub(hi, lo));
    m.t.iter()
        .map(|f| f.map(|j| d(m.v[j as usize])))
        .filter(|p| (0..3).all(|k| p.iter().any(|q| q[k] >= lo[k] - g) && p.iter().any(|q| q[k] <= hi[k] + g)))
        .collect()
}

/// Candidate fill triangle crosses the surface near the hole.
fn crosses(t: [[f64; 3]; 3], near: &[[[f64; 3]; 3]]) -> bool {
    let lo: [f64; 3] = std::array::from_fn(|k| t[0][k].min(t[1][k]).min(t[2][k]));
    let hi: [f64; 3] = std::array::from_fn(|k| t[0][k].max(t[1][k]).max(t[2][k]));
    near.iter().any(|s| {
        if (0..3).any(|k| s.iter().all(|p| p[k] < lo[k]) || s.iter().all(|p| p[k] > hi[k])) {
            return false;
        }
        let shared = t.iter().filter(|p| s.contains(p)).count();
        shared < 2
            && ((0..3).any(|k| seg_tri(t[k], t[(k + 1) % 3], s[0], s[1], s[2])) || (0..3).any(|k| seg_tri(s[k], s[(k + 1) % 3], t[0], t[1], t[2])))
    })
}

const CONSTRAINED_MAX: usize = 160;

/// Triangulate a boundary loop; triangles (l[i], l[m], l[k]) with i < m < k
/// follow the loop direction. Each result is checked against the nearby
/// surface; a fill that crosses it is replaced by the next method:
/// min-area, planar ear clipping, min-area avoiding crossings, fan.
fn fill_loop(m: &Mesh, l: &[u32], edges: &std::collections::HashSet<(u32, u32)>) -> (Vec<[u32; 3]>, &'static str) {
    if l.len() == 3 {
        return (vec![[l[0], l[1], l[2]]], "triangle");
    }
    let near = near_faces(m, l);
    let ok = |tris: &[[u32; 3]]| !tris.iter().any(|t| crosses(t.map(|j| d(m.v[j as usize])), &near));
    let free = if l.len() <= DP_MAX { min_area(m, l, edges, None) } else { None };
    if let Some(t) = &free {
        if ok(t) {
            return (free.unwrap(), "min-area");
        }
    }
    if let Some(t) = ear_clip(m, l, edges) {
        if ok(&t) {
            return (t, "planar");
        }
    }
    if l.len() <= CONSTRAINED_MAX {
        if let Some(t) = min_area(m, l, edges, Some(&near)) {
            return (t, "min-area, avoiding surface");
        }
    }
    match free {
        Some(t) => (t, "min-area, crosses surface"),
        None => (fan(m, l), "fan, may cross surface"),
    }
}

/// Minimal-area triangulation; with `avoid`, triangles crossing those faces are
/// not allowed (None if no triangulation is left).
fn min_area(m: &Mesh, l: &[u32], edges: &std::collections::HashSet<(u32, u32)>, avoid: Option<&[[[f64; 3]; 3]]>) -> Option<Vec<[u32; 3]>> {
    let n = l.len();
    let p: Vec<[f64; 3]> = l.iter().map(|&i| d(m.v[i as usize])).collect();
    // a diagonal (i, k) that is already a mesh edge would make it non-manifold
    let diag_ok = |i: usize, k: usize| k == i + 1 || (i == 0 && k == n - 1) || !edges.contains(&ekey(l[i], l[k]));
    let area = |i: usize, j: usize, k: usize| {
        if !diag_ok(i, j) || !diag_ok(j, k) || !diag_ok(i, k) {
            return f64::INFINITY;
        }
        let a = norm(cross(sub(p[j], p[i]), sub(p[k], p[i])));
        match avoid {
            Some(near) if crosses([p[i], p[j], p[k]], near) => f64::INFINITY,
            _ => a,
        }
    };
    let mut w = vec![0f64; n * n];
    let mut arg = vec![0u32; n * n];
    for gap in 2..n {
        for i in 0..n - gap {
            let k = i + gap;
            let mut best = f64::INFINITY;
            let mut bm = i + 1;
            for mm in i + 1..k {
                let c = w[i * n + mm] + w[mm * n + k];
                if c >= best {
                    continue;
                }
                let c = c + area(i, mm, k);
                if c < best {
                    best = c;
                    bm = mm;
                }
            }
            w[i * n + k] = best;
            arg[i * n + k] = bm as u32;
        }
    }
    if !w[n - 1].is_finite() {
        return None;
    }
    let mut out = Vec::with_capacity(n - 2);
    let mut st = vec![(0usize, n - 1)];
    while let Some((i, k)) = st.pop() {
        if k < i + 2 {
            continue;
        }
        let mm = arg[i * n + k] as usize;
        out.push([l[i], l[mm], l[k]]);
        st.push((i, mm));
        st.push((mm, k));
    }
    Some(out)
}

/// Newell normal of a polygon.
fn newell(p: &[[f64; 3]]) -> [f64; 3] {
    let mut n = [0.0; 3];
    for i in 0..p.len() {
        let (a, b) = (p[i], p[(i + 1) % p.len()]);
        n[0] += (a[1] - b[1]) * (a[2] + b[2]);
        n[1] += (a[2] - b[2]) * (a[0] + b[0]);
        n[2] += (a[0] - b[0]) * (a[1] + b[1]);
    }
    n
}

/// Ear clipping in the loop's best-fit plane. None if the projection is not
/// a simple polygon (no ear found).
fn ear_clip(m: &Mesh, l: &[u32], edges: &std::collections::HashSet<(u32, u32)>) -> Option<Vec<[u32; 3]>> {
    let p3: Vec<[f64; 3]> = l.iter().map(|&i| d(m.v[i as usize])).collect();
    let n = newell(&p3);
    let ln = norm(n);
    if ln == 0.0 {
        return None;
    }
    let n = n.map(|x| x / ln);
    let u = if n[0].abs() < 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
    let u = cross(n, u);
    let u = u.map(|x| x / norm(u));
    let v = cross(n, u);
    let p: Vec<[f64; 2]> = p3.iter().map(|q| [dot(*q, u), dot(*q, v)]).collect();
    // with this frame, the loop is counter-clockwise when its Newell normal is +n
    let cr = |a: [f64; 2], b: [f64; 2], c: [f64; 2]| (b[0] - a[0]) * (c[1] - a[1]) - (b[1] - a[1]) * (c[0] - a[0]);
    let mut idx: Vec<usize> = (0..l.len()).collect();
    let mut out = Vec::with_capacity(l.len() - 2);
    let mut guard = 0;
    while idx.len() > 3 {
        let k = idx.len();
        let mut found = false;
        for j in 0..k {
            let (a, b, c) = (idx[(j + k - 1) % k], idx[j], idx[(j + 1) % k]);
            if cr(p[a], p[b], p[c]) <= 0.0 || (k > 3 && edges.contains(&ekey(l[a], l[c]))) {
                continue;
            }
            let inside = idx.iter().any(|&q| {
                q != a && q != b && q != c && p[q] != p[a] && p[q] != p[b] && p[q] != p[c] && cr(p[a], p[b], p[q]) >= 0.0 && cr(p[b], p[c], p[q]) >= 0.0 && cr(p[c], p[a], p[q]) >= 0.0
            });
            if inside {
                continue;
            }
            out.push([l[a], l[b], l[c]]);
            idx.remove(j);
            found = true;
            break;
        }
        if !found {
            return None;
        }
        guard += 1;
        if guard > l.len() {
            return None;
        }
    }
    out.push([l[idx[0]], l[idx[1]], l[idx[2]]]);
    Some(out)
}

/// Fan from the first vertex (no new vertex, so it stays a pure triangulation).
fn fan(_m: &Mesh, l: &[u32]) -> Vec<[u32; 3]> {
    (1..l.len() - 1).map(|i| [l[0], l[i], l[i + 1]]).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Unit cube, 12 triangles, outward.
    pub(super) fn cube() -> Mesh {
        let v = (0..8).map(|i| [(i & 1) as f32, ((i >> 1) & 1) as f32, ((i >> 2) & 1) as f32]).collect();
        let t = vec![
            [0, 2, 1], [1, 2, 3], [4, 5, 6], [5, 7, 6], [0, 1, 4], [1, 5, 4],
            [2, 6, 3], [3, 6, 7], [0, 4, 2], [2, 4, 6], [1, 3, 5], [3, 7, 5],
        ];
        Mesh { v, t }
    }

    #[test]
    fn cube_is_clean() {
        let mut m = cube();
        assert!((m.volume() - 1.0).abs() < 1e-9);
        let r = repair(&mut m);
        assert!(r.closed());
        assert_eq!((r.flipped, r.components_inverted, r.holes.len()), (0, 0, 0));
    }

    #[test]
    fn fills_open_top_and_fixes_flips() {
        let mut m = cube();
        m.t.retain(|f| !f.iter().all(|&i| i >= 4)); // remove the top (z=1) face
        m.t[0].swap(1, 2); // one flipped face
        m.t.push(m.t[3]); // a duplicate
        let r = repair(&mut m);
        assert_eq!(r.duplicates_removed, 1);
        assert_eq!(r.flipped, 1);
        assert_eq!(r.holes.len(), 1);
        assert_eq!(r.holes[0].edges, 4);
        assert!(r.closed(), "{r:?}");
        assert!((m.volume() - 1.0).abs() < 1e-9);
    }

    #[test]
    fn inverted_mesh_turned_outward() {
        let mut m = cube();
        for f in &mut m.t {
            f.swap(1, 2);
        }
        let r = repair(&mut m);
        assert_eq!(r.components_inverted, 1);
        assert!((m.volume() - 1.0).abs() < 1e-9);
    }

    #[test]
    fn big_planar_hole_ear_clipped() {
        // disc of 400 boundary vertices capped on one side only, plus a cone apex
        let n = 400;
        let mut v: Vec<[f32; 3]> = (0..n).map(|i| {
            let a = i as f32 / n as f32 * std::f32::consts::TAU;
            [a.cos(), a.sin(), 0.0]
        }).collect();
        v.push([0.0, 0.0, 1.0]);
        let t = (0..n as u32).map(|i| [i, (i + 1) % n as u32, n as u32]).collect();
        let mut m = Mesh { v, t };
        let r = repair(&mut m);
        assert!(!r.holes[0].method.starts_with("fan"), "{:?}", r.holes);
        assert!(r.closed());
        assert!(m.volume() > 0.0);
    }
}

/// Segment p-q crosses triangle abc strictly inside both (touching does not count).
fn seg_tri(p: [f64; 3], q: [f64; 3], a: [f64; 3], b: [f64; 3], c: [f64; 3]) -> bool {
    let e1 = sub(b, a);
    let e2 = sub(c, a);
    let dir = sub(q, p);
    let h = cross(dir, e2);
    let det = dot(e1, h);
    let scale = norm(e1) * norm(e2) * norm(dir);
    if det.abs() <= 1e-12 * scale {
        return false; // parallel or coplanar: not counted
    }
    // both ends clearly on opposite sides of the plane (coplanar touching
    // faces of subdivided meshes give crossings 1e-17 mm deep otherwise)
    let n = cross(e1, e2);
    let ln = norm(n);
    let tol = 1e-9 * (norm(e1) + norm(e2) + norm(dir));
    let (dp, dq) = (dot(sub(p, a), n) / ln, dot(sub(q, a), n) / ln);
    if dp * dq >= 0.0 || dp.abs() <= tol || dq.abs() <= tol {
        return false;
    }
    let s = sub(p, a);
    let u = dot(s, h) / det;
    let qv = cross(s, e1);
    let v = dot(dir, qv) / det;
    let t = dot(e2, qv) / det;
    let e = 1e-9;
    u > e && v > e && u + v < 1.0 - e && t > e && t < 1.0 - e
}

/// Pairs of faces that cross each other (not counting faces that share an
/// edge, or touch at a point). Uniform grid broad phase.
pub fn self_intersections(m: &Mesh, limit: usize) -> Vec<(u32, u32)> {
    let nf = m.t.len();
    if nf == 0 {
        return vec![];
    }
    let (lo, hi) = m.bounds();
    let ext: Vec<f64> = (0..3).map(|k| (hi[k] - lo[k]).max(1e-9)).collect();
    // about one face per cell on average
    let cell = (ext[0] * ext[1] * ext[2] / nf as f64).cbrt().max(1e-9) * 2.0;
    let dim: Vec<i64> = ext.iter().map(|e| ((e / cell).ceil() as i64).max(1)).collect();
    let cidx = |p: [f64; 3], k: usize| (((p[k] - lo[k]) / cell) as i64).clamp(0, dim[k] - 1);
    let mut grid: HashMap<(i64, i64, i64), Vec<u32>> = HashMap::new();
    let mut boxes = Vec::with_capacity(nf);
    for (i, f) in m.t.iter().enumerate() {
        let p = f.map(|j| d(m.v[j as usize]));
        let mn: [f64; 3] = std::array::from_fn(|k| p[0][k].min(p[1][k]).min(p[2][k]));
        let mx: [f64; 3] = std::array::from_fn(|k| p[0][k].max(p[1][k]).max(p[2][k]));
        boxes.push((mn, mx));
        let (a, b) = ([0, 1, 2].map(|k| cidx(mn, k)), [0, 1, 2].map(|k| cidx(mx, k)));
        for x in a[0]..=b[0] {
            for y in a[1]..=b[1] {
                for z in a[2]..=b[2] {
                    grid.entry((x, y, z)).or_default().push(i as u32);
                }
            }
        }
    }
    let mut out = std::collections::HashSet::new();
    for list in grid.values() {
        for (ii, &i) in list.iter().enumerate() {
            for &j in &list[ii + 1..] {
                let (bi, bj) = (&boxes[i as usize], &boxes[j as usize]);
                if (0..3).any(|k| bi.1[k] < bj.0[k] || bj.1[k] < bi.0[k]) {
                    continue;
                }
                let (fi, fj) = (m.t[i as usize], m.t[j as usize]);
                let shared = fi.iter().filter(|v| fj.contains(v)).count();
                if shared >= 2 {
                    continue;
                }
                let pi = fi.map(|k| d(m.v[k as usize]));
                let pj = fj.map(|k| d(m.v[k as usize]));
                let hit = (0..3).any(|k| seg_tri(pi[k], pi[(k + 1) % 3], pj[0], pj[1], pj[2])) || (0..3).any(|k| seg_tri(pj[k], pj[(k + 1) % 3], pi[0], pi[1], pi[2]));
                if hit {
                    out.insert((i.min(j), i.max(j)));
                    if out.len() >= limit {
                        return out.into_iter().collect();
                    }
                }
            }
        }
    }
    let mut v: Vec<_> = out.into_iter().collect();
    v.sort_unstable();
    v
}

#[cfg(test)]
mod si_tests {
    use super::*;

    /// How far an edge of one face goes through the other: min distance of the
    /// crossing point to the edge ends, max over crossing edges.
    fn depth(m: &Mesh, a: u32, b: u32) -> f64 {
        let pa = m.t[a as usize].map(|k| d(m.v[k as usize]));
        let pb = m.t[b as usize].map(|k| d(m.v[k as usize]));
        let mut best: f64 = 0.0;
        for (x, y) in [(pa, pb), (pb, pa)] {
            for k in 0..3 {
                let (p, q) = (x[k], x[(k + 1) % 3]);
                if seg_tri(p, q, y[0], y[1], y[2]) {
                    let n = cross(sub(y[1], y[0]), sub(y[2], y[0]));
                    let (dp, dq) = (dot(sub(p, y[0]), n) / norm(n), dot(sub(q, y[0]), n) / norm(n));
                    best = best.max(dp.abs().min(dq.abs()));
                }
            }
        }
        best
    }

    #[test]
    fn crossing_triangles_found() {
        let m = Mesh {
            v: vec![[0.0, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 2.0, 0.0], [0.5, 0.5, -1.0], [0.5, 0.5, 1.0], [1.5, 1.5, 1.0]],
            t: vec![[0, 1, 2], [3, 4, 5]],
        };
        assert_eq!(self_intersections(&m, 10), vec![(0, 1)]);
        assert!(self_intersections(&tests::cube(), 10).is_empty());
    }

    /// KAKUDAI_SI=model.stl cargo test --release -p kakudai-core si_file -- --nocapture
    #[test]
    fn si_file() {
        let Ok(p) = std::env::var("KAKUDAI_SI") else { return };
        let mut m = crate::load::load_stl(&std::fs::read(&p).unwrap());
        let before = m.t.len();
        let t = std::time::Instant::now();
        let r = repair(&mut m);
        println!("repair {:?}", t.elapsed());
        let t = std::time::Instant::now();
        let _ = edge_faces(&m.t);
        println!("edge_faces {:?}", t.elapsed());
        let t = std::time::Instant::now();
        let si = self_intersections(&m, 1000);
        println!("scan {:?}", t.elapsed());
        let fill = si.iter().filter(|(a, b)| *a as usize >= before - r.degenerate_removed - r.duplicates_removed || *b as usize >= before - r.degenerate_removed - r.duplicates_removed).count();
        println!("{} crossing pairs, {} involve fill triangles", si.len(), fill);
        let mut depths: Vec<f64> = si.iter().map(|(a, b)| depth(&m, *a, *b)).collect();
        depths.sort_by(|a, b| b.partial_cmp(a).unwrap());
        println!("deepest crossings (mm): {:?}", &depths[..depths.len().min(10)]);
        println!("shallowest: {:?}", &depths[depths.len().saturating_sub(5)..]);
    }
}
