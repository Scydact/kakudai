//! Automatic cut planning after Chopper (Luo, Baran, Rusinkiewicz, Matusik,
//! SIGGRAPH Asia 2012): beam search over BSP trees of planar cuts, on a
//! simplified proxy mesh. The chosen cut sequence is then replayed on the full
//! mesh (`cut::split_plan`).
//!
//! Per step each tree in the beam cuts its part that needs the most print
//! volumes. Candidates: 129 normals (thrice-subdivided octahedron) + the part's
//! principal axes + X, Y, Z; offsets every `offset_step_mm`. Objectives (paper
//! weights): f_part 1, f_util 0.05, f_connector 1, f_fragility (0 or inf),
//! f_seam 0.1, f_symmetry 0.25. Changes from the paper (Inferred, for speed):
//! f_part, f_util, f_seam and f_symmetry are computed for every candidate from
//! one sweep per normal; f_connector and f_fragility only for the `top_k`
//! cheapest candidates of a part. Print volume counts use the part's extents
//! in a frame of the cut normal and the section's principal axes, not the exact
//! minimum OBB. Seam cost uses per-vertex visibility (ambient occlusion).

use crate::bvh::Bvh;
use crate::cut::{bbox, from_manifold, size_of, Plane};
use crate::mesh::{cross, d as dv, dot, norm, sub, Mesh};
use manifold_rust::manifold::Manifold;
use manifold_rust::types::OpType;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// axis planes, proportional positions: fast first result
    Axis,
    /// Chopper-style beam search
    Beam,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct SearchSettings {
    pub mode: Mode,
    pub beam_width: usize,
    /// octahedron subdivision per edge: 8 gives Chopper's 129 normals
    pub subdivisions: usize,
    pub offset_step_mm: f64,
    /// candidates per part that get the connector and fragility terms
    pub top_k: usize,
    /// target triangle count of the proxy mesh
    pub proxy_tris: usize,
    pub w_part: f64,
    pub w_util: f64,
    pub w_connector: f64,
    pub w_seam: f64,
    pub w_symmetry: f64,
    pub fragility: bool,
    /// Chopper's connector threshold T_c
    pub t_c: f64,
    /// penalty per part smaller than `small_frac` of the model volume
    /// (not in Chopper; stops thin wafers between close cuts, Inferred)
    pub w_small: f64,
    /// Joint load under gravity (Z up): for the cut with the weakest joint,
    /// weight carried above it / cut area, over the model size. A light
    /// stand-in for Chopper's FEM stress term (Inferred). 0 = off.
    pub w_structure: f64,
    pub small_frac: f64,
}

impl Default for SearchSettings {
    fn default() -> Self {
        SearchSettings {
            mode: Mode::Beam,
            beam_width: 4,
            subdivisions: 8,
            offset_step_mm: 5.0,
            top_k: 12,
            proxy_tris: 30_000,
            w_part: 1.0,
            w_util: 0.05,
            w_connector: 1.0,
            w_seam: 0.1,
            w_symmetry: 0.25,
            fragility: true,
            t_c: 10.0,
            w_small: 0.3,
            w_structure: 0.0,
            small_frac: 0.03,
        }
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct SearchReport {
    pub proxy_triangles: usize,
    pub symmetry_plane: Option<Plane>,
    pub steps: usize,
    pub candidates_scored: usize,
    pub candidates_full: usize,
    pub score: f64,
    pub terms: HashMap<String, f64>,
}

pub use kakudai_orient::normals;
use kakudai_orient::{pca, tiles};

/// Uniform grid for nearest-point queries.
struct PointGrid {
    cell: f64,
    lo: [f64; 3],
    map: HashMap<(i64, i64, i64), Vec<u32>>,
    pts: Vec<[f64; 3]>,
}

impl PointGrid {
    fn new(pts: Vec<[f64; 3]>, cell: f64) -> PointGrid {
        let mut lo = [f64::INFINITY; 3];
        for p in &pts {
            for k in 0..3 {
                lo[k] = lo[k].min(p[k]);
            }
        }
        let mut g = PointGrid { cell, lo, map: HashMap::new(), pts };
        for (i, p) in g.pts.iter().enumerate() {
            let k = g.key(*p);
            g.map.entry(k).or_default().push(i as u32);
        }
        g
    }
    fn key(&self, p: [f64; 3]) -> (i64, i64, i64) {
        let f = |k: usize| ((p[k] - self.lo[k]) / self.cell).floor() as i64;
        (f(0), f(1), f(2))
    }
    /// Nearest point index and distance, searching up to `rings` cells away.
    fn nearest(&self, p: [f64; 3], rings: i64) -> Option<(usize, f64)> {
        let k = self.key(p);
        let mut best: Option<(usize, f64)> = None;
        for r in 0..=rings {
            for x in -r..=r {
                for y in -r..=r {
                    for z in -r..=r {
                        if x.abs().max(y.abs()).max(z.abs()) != r {
                            continue;
                        }
                        if let Some(v) = self.map.get(&(k.0 + x, k.1 + y, k.2 + z)) {
                            for &i in v {
                                let dd = norm(sub(self.pts[i as usize], p));
                                if best.is_none_or(|b| dd < b.1) {
                                    best = Some((i as usize, dd));
                                }
                            }
                        }
                    }
                }
            }
            if let Some(b) = best {
                if b.1 <= r as f64 * self.cell {
                    return best;
                }
            }
        }
        best
    }
}

fn vertex_normals(m: &Mesh) -> Vec<[f64; 3]> {
    let mut n = vec![[0.0; 3]; m.v.len()];
    for f in &m.t {
        let [a, b, c] = f.map(|i| dv(m.v[i as usize]));
        let fnm = cross(sub(b, a), sub(c, a));
        for &i in f {
            for k in 0..3 {
                n[i as usize][k] += fnm[k];
            }
        }
    }
    n.iter().map(|x| {
        let l = norm(*x).max(1e-30);
        x.map(|y| y / l)
    }).collect()
}

/// Debug timer (KAKUDAI_DEBUG); `Instant::now` panics on wasm32-unknown-unknown.
#[cfg(not(target_arch = "wasm32"))]
fn tick() -> Option<std::time::Instant> {
    Some(std::time::Instant::now())
}
#[cfg(target_arch = "wasm32")]
fn tick() -> Option<std::time::Instant> {
    None
}
fn since(t: &Option<std::time::Instant>) -> String {
    t.map(|t| format!("{:?}", t.elapsed())).unwrap_or_default()
}

/// Fixed data for one search.
struct Ctx<'a> {
    s: &'a SearchSettings,
    bed_sorted: [f64; 3],
    v_print: f64,
    print_diag: f64,
    diag: f64,
    theta0: f64,
    /// volume of the whole (proxy) model
    v_total: f64,
    bvh: Bvh,
    /// visibility (fraction of unoccluded rays) at root proxy vertices
    vis: PointGrid,
    vis_val: Vec<f64>,
    sym: Option<Plane>,
    protect: Vec<crate::cut::Protect>,
    mean_vis: f64,
    normals: Vec<[f64; 3]>,
    conn_r: f64,
    wall: f64,
}

impl Ctx<'_> {
    fn visibility(&self, p: [f64; 3]) -> f64 {
        match self.vis.nearest(p, 3) {
            Some((i, _)) => self.vis_val[i],
            None => 1.0,
        }
    }
    /// Seam estimate for a part that still needs `theta - 1` cuts: each a
    /// mid section across the longest side (ellipse perimeter of the other two
    /// extents), times the mean visibility, over the model diagonal.
    fn future_seam(&self, e: [f64; 3], theta: f64) -> f64 {
        let mut e = e;
        e.sort_by(|a, b| b.partial_cmp(a).unwrap());
        (theta - 1.0).max(0.0) * std::f64::consts::FRAC_PI_2 * (e[1] + e[2]) * self.mean_vis / self.diag
    }
    fn theta(&self, m: &Manifold) -> f64 {
        tiles(crate::cut::part_obb(m).size, self.bed_sorted).min(tiles(size_of(m), self.bed_sorted))
    }
    fn part_future(&self, m: &Manifold) -> f64 {
        let (o, w) = (crate::cut::part_obb(m).size, size_of(m));
        let (to, tw) = (tiles(o, self.bed_sorted), tiles(w, self.bed_sorted));
        self.future_seam(if tw <= to { w } else { o }, tw.min(to))
    }
    fn sym_cost(&self, plane: &Plane, part: &Manifold) -> f64 {
        let Some(sp) = self.sym else { return 0.0 };
        let (lo, hi) = bbox(part);
        let c = [0, 1, 2].map(|k| (lo[k] + hi[k]) / 2.0);
        let ext = norm(sub(hi, lo)) / 2.0;
        let (u, v) = plane.frame();
        let cl = plane.local(c);
        let mut acc = 0.0;
        let mut n = 0.0;
        for i in -1..=1 {
            for j in -1..=1 {
                let p = plane.point(cl[0] + i as f64 * ext * 0.5, cl[1] + j as f64 * ext * 0.5, 0.0);
                let _ = (u, v);
                let dd = sp.dist(p);
                let m = [0, 1, 2].map(|k| p[k] - 2.0 * dd * sp.n[k]);
                let e = plane.dist(m);
                acc += e * e;
                n += 1.0;
            }
        }
        (acc / n).sqrt() / self.diag
    }
}

/// One candidate cut of one part.
#[derive(Clone)]
struct Cand {
    plane: Plane,
    theta_b: f64,
    theta_a: f64,
    util_b: f64,
    util_a: f64,
    /// halves smaller than small_frac of the model (0, 1 or 2)
    small: f64,
    /// joint load term of this cut (see w_structure)
    stress: f64,
    seam: f64,
    /// estimated seam of the cuts the halves will still need (Chopper)
    fut: f64,
    sym: f64,
    /// connector term, None until computed; inf = infeasible
    conn: Option<f64>,
}

/// Cheap terms for every normal and offset, by one sweep per normal.
fn sweep(ctx: &Ctx, part: &Manifold, mesh: &Mesh, vis: &[f64], scored: &mut usize) -> Vec<Cand> {
    let s = ctx.s;
    let pts: Vec<[f64; 3]> = mesh.v.iter().map(|&p| dv(p)).collect();
    // print frames a half may use: world axes, and the part's minimum OBB axes
    let obb = crate::cut::part_obb(part);
    let ax6: [[f64; 3]; 6] = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0], obb.axes[0], obb.axes[1], obb.axes[2]];
    let p6: Vec<[f64; 6]> = pts.iter().map(|p| std::array::from_fn(|a| dot(*p, ax6[a]))).collect();
    const E6: [f64; 12] = [f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY];
    let grow6 = |mut b: [f64; 12], q: &[f64; 6]| {
        for a in 0..6 {
            b[2 * a] = b[2 * a].min(q[a]);
            b[2 * a + 1] = b[2 * a + 1].max(q[a]);
        }
        b
    };
    let merge6 = |mut b: [f64; 12], c: &[f64; 12]| {
        for a in 0..6 {
            b[2 * a] = b[2 * a].min(c[2 * a]);
            b[2 * a + 1] = b[2 * a + 1].max(c[2 * a + 1]);
        }
        b
    };
    let theta6 = |b: &[f64; 12]| {
        let w = [b[1] - b[0], b[3] - b[2], b[5] - b[4]];
        let o = [b[7] - b[6], b[9] - b[8], b[11] - b[10]];
        tiles(w, ctx.bed_sorted).min(tiles(o, ctx.bed_sorted))
    };
    let fut6 = |b: &[f64; 12]| {
        let w = [b[1] - b[0], b[3] - b[2], b[5] - b[4]];
        let o = [b[7] - b[6], b[9] - b[8], b[11] - b[10]];
        let (tw, to) = (tiles(w, ctx.bed_sorted), tiles(o, ctx.bed_sorted));
        ctx.future_seam(if tw <= to { w } else { o }, tw.min(to))
    };
    let axes = pca(&pts);
    let mut ns = ctx.normals.clone();
    for a in axes.iter().chain([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]].iter()) {
        if !ns.iter().any(|q| dot(*q, *a).abs() > (1.0f64).to_radians().cos()) {
            ns.push(*a);
        }
    }
    let one = |n: [f64; 3]| -> Vec<Cand> {
        let mut out = vec![];
        let plane0 = Plane::new(n, 0.0);
        let (u0, v0) = plane0.frame();
        // section frame: principal axes of the points projected on the plane
        let proj: Vec<[f64; 2]> = pts.iter().map(|p| [dot(*p, u0), dot(*p, v0)]).collect();
        let np = proj.len() as f64;
        let (mx, my) = proj.iter().fold((0.0, 0.0), |a, p| (a.0 + p[0] / np, a.1 + p[1] / np));
        let (mut sxx, mut syy, mut sxy) = (0.0, 0.0, 0.0);
        for p in &proj {
            let (dx, dy) = (p[0] - mx, p[1] - my);
            sxx += dx * dx;
            syy += dy * dy;
            sxy += dx * dy;
        }
        let ang = 0.5 * (2.0 * sxy).atan2(sxx - syy);
        let (ca, sa) = (ang.cos(), ang.sin());
        let h: Vec<f64> = pts.iter().map(|p| dot(*p, n)).collect();
        let st: Vec<[f64; 2]> = proj.iter().map(|p| [p[0] * ca + p[1] * sa, -p[0] * sa + p[1] * ca]).collect();
        let (lo, hi) = h.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |a, &x| (a.0.min(x), a.1.max(x)));
        let len = hi - lo;
        let mut step = s.offset_step_mm;
        if len / step > 200.0 {
            step = len / 200.0;
        }
        if len < 2.0 * step {
            return out;
        }
        let offs: Vec<f64> = (1..).map(|k| lo + k as f64 * step).take_while(|&x| x < hi - step * 0.5).collect();
        // extents of each side from sorted vertices
        let mut order: Vec<usize> = (0..pts.len()).collect();
        order.sort_by(|&a, &b| h[a].partial_cmp(&h[b]).unwrap());
        let m = order.len();
        let mut pre = vec![E6; m];
        let mut suf = vec![E6; m];
        for (k, &i) in order.iter().enumerate() {
            let prev = if k > 0 { pre[k - 1] } else { E6 };
            pre[k] = grow6(prev, &p6[i]);
        }
        for k in (0..m).rev() {
            let next = if k + 1 < m { suf[k + 1] } else { E6 };
            suf[k] = grow6(next, &p6[order[k]]);
        }
        // area, perimeter cost by a triangle sweep on a finer grid (for the volume integral)
        // midpoints of a fine grid (volume by the midpoint rule) plus the offsets (seam)
        let nfine = ((len / step) * 2.0).ceil().max(1.0) as usize;
        let dz = len / nfine as f64;
        let mut fine: Vec<(f64, bool)> = (0..nfine).map(|k| (lo + (k as f64 + 0.5) * dz, true)).collect();
        fine.extend(offs.iter().map(|&o| (o, false)));
        fine.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
        let mut tri: Vec<(f64, f64, usize)> = mesh.t.iter().enumerate().map(|(i, f)| {
            let a = f.map(|j| h[j as usize]);
            (a[0].min(a[1]).min(a[2]), a[0].max(a[1]).max(a[2]), i)
        }).collect();
        tri.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap());
        let mut active: Vec<usize> = vec![];
        let mut ti = 0;
        let mut area = vec![0.0; fine.len()];
        let mut seam_at: HashMap<usize, f64> = HashMap::new();
        // section bounding box at each offset: the halves' extents must include it
        let mut sec_box: HashMap<usize, [f64; 12]> = HashMap::new();
        let mut off_idx: HashMap<usize, usize> = HashMap::new();
        {
            let mut k = 0;
            for (fi, f) in fine.iter().enumerate() {
                if !f.1 {
                    off_idx.insert(fi, k);
                    k += 1;
                }
            }
        }
        for (fi, &(z, _)) in fine.iter().enumerate() {
            while ti < tri.len() && tri[ti].0 <= z {
                active.push(ti);
                ti += 1;
            }
            active.retain(|&k| tri[k].1 >= z);
            let want_seam = off_idx.contains_key(&fi);
            let mut a2 = 0.0;
            let mut seam = 0.0;
            let mut sb = E6;
            for &k in &active {
                let f = mesh.t[tri[k].2];
                let hv = f.map(|j| h[j as usize]);
                // crossing points on edges
                let mut q: [(f64, f64, usize, usize, f64); 2] = [(0.0, 0.0, 0, 0, 0.0); 2];
                let mut q6: [[f64; 6]; 2] = [[0.0; 6]; 2];
                let mut nq = 0;
                for e in 0..3 {
                    let (i0, i1) = (e, (e + 1) % 3);
                    let (h0, h1) = (hv[i0], hv[i1]);
                    if (h0 < z) != (h1 < z) && nq < 2 {
                        let t = (z - h0) / (h1 - h0);
                        let (p0, p1) = (st[f[i0] as usize], st[f[i1] as usize]);
                        q[nq] = (p0[0] + (p1[0] - p0[0]) * t, p0[1] + (p1[1] - p0[1]) * t, f[i0] as usize, f[i1] as usize, t);
                        let (r0, r1) = (&p6[f[i0] as usize], &p6[f[i1] as usize]);
                        q6[nq] = std::array::from_fn(|a| r0[a] + (r1[a] - r0[a]) * t);
                        nq += 1;
                    }
                }
                if nq != 2 {
                    continue;
                }
                // orient: material on the left when seen from +n
                let fnm = cross(sub(pts[f[1] as usize], pts[f[0] as usize]), sub(pts[f[2] as usize], pts[f[0] as usize]));
                // in-plane outward direction of the face, in (s, t)
                let ou = [dot(fnm, u0), dot(fnm, v0)];
                let o2 = [ou[0] * ca + ou[1] * sa, -ou[0] * sa + ou[1] * ca];
                let (mut a, mut b) = (q[0], q[1]);
                let d = (b.0 - a.0, b.1 - a.1);
                // left normal of d is (-d.y, d.x); it must point away from the outward direction
                if -d.1 * o2[0] + d.0 * o2[1] > 0.0 {
                    std::mem::swap(&mut a, &mut b);
                }
                a2 += a.0 * b.1 - b.0 * a.1;
                if want_seam {
                    sb = grow6(grow6(sb, &q6[0]), &q6[1]);
                    let l = ((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt();
                    let va = vis[a.2] + (vis[a.3] - vis[a.2]) * a.4;
                    let vb = vis[b.2] + (vis[b.3] - vis[b.2]) * b.4;
                    // painted "do not cut" areas make the seam expensive (Chopper: user-painted penalty)
                    let paint = if ctx.protect.is_empty() {
                        0.0
                    } else {
                        let mid = [0, 1, 2].map(|k| 0.5 * (q6[0][k] + q6[1][k]));
                        crate::cut::protect_cost(&ctx.protect, mid)
                    };
                    seam += l * (0.5 * (va + vb) + paint);
                }
            }
            area[fi] = (a2 / 2.0).max(0.0);
            if want_seam {
                seam_at.insert(fi, seam);
                sec_box.insert(fi, sb);
            }
        }
        // volume below each level: midpoint areas x dz
        let mut vol = vec![0.0; fine.len()];
        let mut acc = 0.0;
        for (k, f) in fine.iter().enumerate() {
            vol[k] = acc;
            if f.1 {
                acc += area[k] * dz;
            }
        }
        let total = acc;
        for (&fi, &k) in &off_idx {
            let z = offs[k];
            let cnt = order.partition_point(|&i| h[i] < z);
            if cnt == 0 || cnt == m {
                continue;
            }
            let sb = sec_box.get(&fi).copied().unwrap_or(E6);
            let b = merge6(pre[cnt - 1], &sb);
            let a = merge6(suf[cnt], &sb);
            let (tb, ta) = (theta6(&b), theta6(&a));
            let (vb, va) = (vol[fi], (total - vol[fi]).max(0.0));
            let util = |v: f64, t: f64| 1.0 - v / (t * ctx.v_print);
            let plane = Plane::new(n, z);
            out.push(Cand {
                plane,
                theta_b: tb,
                theta_a: ta,
                util_b: util(vb, tb),
                small: [vb, va].iter().filter(|&&v| v < s.small_frac * ctx.v_total).count() as f64,
                // the +n side is on top when n points up; its weight rests on this cut face
                stress: {
                    let upper = if n[2] >= 0.0 { va } else { vb };
                    // raw load (thin stem under a heavy cap: about 30), bounded to 0..1 so
                    // avoiding a weak joint is worth about one extra part at weight 1
                    let raw = n[2].abs() * upper / area[fi].max(1.0) / ctx.v_total.cbrt();
                    raw / (raw + 10.0)
                },
                util_a: util(va, ta),
                seam: seam_at.get(&fi).copied().unwrap_or(0.0) / ctx.diag,
                fut: fut6(&b) + fut6(&a),
                sym: ctx.sym_cost(&plane, part),
                conn: None,
            });
        }
        out
    };
    let out: Vec<Cand> = par_flat_map(ns, one);
    *scored += out.len();
    out
}

#[cfg(feature = "parallel")]
fn par_flat_map<T: Send, U: Send>(v: Vec<T>, f: impl Fn(T) -> Vec<U> + Sync + Send) -> Vec<U> {
    use rayon::prelude::*;
    v.into_par_iter().flat_map_iter(f).collect()
}

#[cfg(not(feature = "parallel"))]
fn par_flat_map<T, U>(v: Vec<T>, f: impl Fn(T) -> Vec<U>) -> Vec<U> {
    v.into_iter().flat_map(f).collect()
}

/// Chopper's connector term for a section, inf if an island has no spot.
fn connector_term(ctx: &Ctx, part: &Manifold, plane: &Plane) -> f64 {
    let sec = part.transform(&plane.to_local()).slice(plane.d);
    let mut worst: f64 = 0.0;
    for isl in sec.decompose() {
        let ag = isl.area();
        if ag < 1e-6 {
            continue;
        }
        let feas = isl.offset(-(ctx.conn_r + ctx.wall));
        if feas.is_empty() || feas.area() < 1e-9 {
            return f64::INFINITY;
        }
        let a = manifold_rust::cross_section::CrossSection::hull_cross_sections(&[feas]).offset(ctx.conn_r).area();
        worst = worst.max((ag / a.max(1e-9) - ctx.s.t_c).max(0.0));
    }
    worst
}

/// Chopper's fragility test: a surface facing the plane within 1.5 connector
/// diameters, with nothing between it and the plane, leaves a thin fin.
fn fragile(ctx: &Ctx, mesh: &Mesh, vn: &[[f64; 3]], plane: &Plane) -> bool {
    let lim = 1.5 * 2.0 * ctx.conn_r;
    for (i, p) in mesh.v.iter().enumerate() {
        let p = dv(*p);
        let hd = plane.dist(p);
        if hd.abs() >= lim || hd.abs() < 1e-6 {
            continue;
        }
        let c = dot(vn[i], plane.n);
        // above the plane facing up, or below facing down: material runs to the plane
        let dir = if hd > 0.0 && c > 0.95 {
            plane.n.map(|x| -x)
        } else if hd < 0.0 && c < -0.95 {
            plane.n
        } else {
            continue;
        };
        let o = [0, 1, 2].map(|k| (p[k] + dir[k] * 1e-3) as f32);
        if !ctx.bvh.occluded_within(o, dir.map(|x| x as f32), (hd.abs() - 1e-3) as f32) {
            return true;
        }
    }
    false
}

#[derive(Clone)]
struct PartSt {
    id: usize,
    man: Manifold,
    theta: f64,
    vol: f64,
    fits: bool,
    /// future seam estimate
    fut: f64,
    /// cut path key for the evaluation cache
    key: String,
}

#[derive(Clone)]
struct Tree {
    parts: Vec<PartSt>,
    plan: Vec<(usize, Plane)>,
    next_id: usize,
    seam: f64,
    sym: f64,
    conn: f64,
    /// worst joint load over the cuts made so far
    stress: f64,
    score: f64,
}

impl Tree {
    fn done(&self) -> bool {
        self.parts.iter().all(|p| p.fits)
    }
    fn rescore(&mut self, ctx: &Ctx) {
        let s = ctx.s;
        let part: f64 = self.parts.iter().map(|p| p.theta).sum::<f64>() / ctx.theta0;
        let util = self.parts.iter().map(|p| 1.0 - p.vol / (p.theta * ctx.v_print)).fold(0.0, f64::max);
        let fut: f64 = self.parts.iter().map(|p| p.fut).sum();
        let small = self.parts.iter().filter(|p| p.vol < s.small_frac * ctx.v_total).count() as f64;
        self.score = s.w_part * part + s.w_util * util + s.w_connector * self.conn + s.w_seam * (self.seam + fut) + s.w_symmetry * self.sym + s.w_small * small + s.w_structure * self.stress;
    }
}

/// Mean RMS distance between two planes over sample points of a part box.
fn plane_dist(a: &Plane, b: &Plane, part: &Manifold) -> f64 {
    let (lo, hi) = bbox(part);
    let c = [0, 1, 2].map(|k| (lo[k] + hi[k]) / 2.0);
    let ext = norm(sub(hi, lo)) / 2.0;
    let one = |p: &Plane, q: &Plane| {
        let cl = p.local(c);
        let mut acc = 0.0;
        for i in -1..=1 {
            for j in -1..=1 {
                let x = p.point(cl[0] + i as f64 * ext * 0.5, cl[1] + j as f64 * ext * 0.5, 0.0);
                acc += q.dist(x).powi(2);
            }
        }
        (acc / 9.0).sqrt()
    };
    0.5 * (one(a, b) + one(b, a))
}

/// Find the dominant reflective symmetry plane through the centroid, if any.
fn symmetry(mesh: &Mesh, normals: &[[f64; 3]], diag: f64) -> Option<Plane> {
    // area-weighted surface samples, deterministic
    let areas: Vec<f64> = mesh.t.iter().map(|f| crate::mesh::tri_area(mesh, f)).collect();
    let total: f64 = areas.iter().sum();
    let want = 1500.0;
    let mut pts = vec![];
    let mut acc = 0.0;
    let mut seed = 0x9E3779B97F4A7C15u64;
    let mut rnd = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 11) as f64 / (1u64 << 53) as f64
    };
    for (i, f) in mesh.t.iter().enumerate() {
        acc += areas[i] / total * want;
        while acc >= 1.0 {
            acc -= 1.0;
            let (mut r1, mut r2) = (rnd(), rnd());
            if r1 + r2 > 1.0 {
                r1 = 1.0 - r1;
                r2 = 1.0 - r2;
            }
            let [a, b, c] = f.map(|j| dv(mesh.v[j as usize]));
            pts.push([0, 1, 2].map(|k| a[k] + r1 * (b[k] - a[k]) + r2 * (c[k] - a[k])));
        }
    }
    if pts.len() < 10 {
        return None;
    }
    let n = pts.len() as f64;
    let cen = pts.iter().fold([0.0; 3], |a, p| [a[0] + p[0] / n, a[1] + p[1] / n, a[2] + p[2] / n]);
    let grid = PointGrid::new(pts.clone(), diag / 40.0);
    let mut best: Option<(f64, Plane)> = None;
    let mut cands: Vec<[f64; 3]> = normals.to_vec();
    cands.extend(pca(&pts));
    for nrm in cands {
        let pl = Plane::new(nrm, dot(nrm, cen));
        // Hausdorff-style: worst nearest distance of mirrored samples (95th percentile)
        let mut ds: Vec<f64> = pts
            .iter()
            .step_by(3)
            .map(|p| {
                let dd = pl.dist(*p);
                let m = [0, 1, 2].map(|k| p[k] - 2.0 * dd * pl.n[k]);
                grid.nearest(m, 4).map(|x| x.1).unwrap_or(diag)
            })
            .collect();
        ds.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let score = ds[(ds.len() as f64 * 0.95) as usize];
        if best.is_none_or(|b| score < b.0) {
            best = Some((score, pl));
        }
    }
    let (score, pl) = best?;
    (score < 0.03 * diag).then_some(pl)
}

/// Visibility per vertex: fraction of 16 hemisphere rays that escape.
fn visibility(mesh: &Mesh, bvh: &Bvh, vn: &[[f64; 3]], scale: f64) -> Vec<f64> {
    // 16 directions on the unit sphere (Fibonacci)
    let k = 16;
    let dirs: Vec<[f64; 3]> = (0..k)
        .map(|i| {
            let y = 1.0 - (i as f64 + 0.5) / k as f64 * 2.0;
            let r = (1.0 - y * y).sqrt();
            let phi = i as f64 * 2.399963229728653;
            [r * phi.cos(), y, r * phi.sin()]
        })
        .collect();
    mesh.v
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let p = dv(*p);
            let n = vn[i];
            let o = [0, 1, 2].map(|q| (p[q] + n[q] * scale) as f32);
            let mut free = 0;
            for d in &dirs {
                let d = if dot(*d, n) < 0.0 { d.map(|x| -x) } else { *d };
                if !bvh.occluded(o, d.map(|x| x as f32)) {
                    free += 1;
                }
            }
            free as f64 / k as f64
        })
        .collect()
}

/// Simplified copy of the solid for the search.
pub fn proxy(m: &Manifold, target: usize) -> Manifold {
    if m.num_tri() <= target {
        return m.clone();
    }
    let (lo, hi) = bbox(m);
    let diag = norm(sub(hi, lo));
    let mut tol = diag * 5e-4;
    let mut p = m.simplify(tol);
    for _ in 0..6 {
        if p.num_tri() <= target {
            break;
        }
        tol *= 2.0;
        p = m.simplify(tol);
    }
    p
}

/// Beam search. Returns the cut plan (parent node id, plane) for `split_plan`.
#[allow(clippy::too_many_arguments)]
pub fn search(solid: &Manifold, bed: [f64; 3], max_parts: usize, s: &SearchSettings, conn_d: f64, wall: f64, protect: &[crate::cut::Protect], log: &mut dyn FnMut(String)) -> (Vec<(usize, Plane)>, SearchReport) {
    let mut rep = SearchReport::default();
    let px = proxy(solid, s.proxy_tris);
    rep.proxy_triangles = px.num_tri();
    let mesh = from_manifold(&px);
    let bvh = Bvh::build(&mesh);
    let vn = vertex_normals(&mesh);
    let (lo, hi) = bbox(&px);
    let diag = norm(sub(hi, lo));
    let t_pre = tick();
    let vis_val = visibility(&mesh, &bvh, &vn, diag * 1e-4);
    if std::env::var("KAKUDAI_DEBUG").is_ok() {
        eprintln!("  visibility: {}", since(&t_pre));
    }
    let normals = normals(s.subdivisions);
    let t_sym = tick();
    let sym = symmetry(&mesh, &normals, diag);
    if std::env::var("KAKUDAI_DEBUG").is_ok() {
        eprintln!("  symmetry: {}", since(&t_sym));
    }
    rep.symmetry_plane = sym;
    let mut bed_sorted = bed;
    bed_sorted.sort_by(|a, b| b.partial_cmp(a).unwrap());
    let vis = PointGrid::new(mesh.v.iter().map(|&p| dv(p)).collect(), diag / 100.0);
    let mut ctx = Ctx {
        s,
        bed_sorted,
        v_print: bed[0] * bed[1] * bed[2],
        print_diag: norm(bed),
        diag,
        theta0: 1.0,
        v_total: 1.0,
        bvh,
        vis,
        vis_val,
        sym,
        protect: protect.to_vec(),
        mean_vis: 1.0,
        normals,
        conn_r: conn_d / 2.0,
        wall,
    };
    ctx.theta0 = ctx.theta(&px);
    ctx.v_total = px.volume();
    ctx.mean_vis = if ctx.vis_val.is_empty() { 1.0 } else { ctx.vis_val.iter().sum::<f64>() / ctx.vis_val.len() as f64 };
    log(format!("search: proxy {} triangles, theta0 {}, symmetry {}", rep.proxy_triangles, ctx.theta0, if sym.is_some() { "found" } else { "none" }));
    let root = PartSt { id: 0, theta: ctx.theta0, vol: px.volume(), fits: crate::cut::fits_part(&px, bed), fut: ctx.part_future(&px), man: px, key: String::new() };
    let mut t0 = Tree { parts: vec![root], plan: vec![], next_id: 1, seam: 0.0, sym: 0.0, conn: 0.0, stress: 0.0, score: 0.0 };
    t0.rescore(&ctx);
    let mut beam = vec![t0];
    // evaluation cache: part key -> ranked candidates
    let mut cache: HashMap<String, Vec<Cand>> = HashMap::new();
    while !beam.iter().all(|t| t.done()) {
        rep.steps += 1;
        if rep.steps > max_parts {
            break;
        }
        let mut next: Vec<Tree> = vec![];
        for t in &beam {
            if t.done() {
                next.push(t.clone());
                continue;
            }
            let (pi, part) = t.parts.iter().enumerate().filter(|(_, p)| !p.fits).max_by(|a, b| (a.1.theta, a.1.vol).partial_cmp(&(b.1.theta, b.1.vol)).unwrap()).unwrap();
            let cands = cache.entry(part.key.clone()).or_insert_with(|| {
                let pm = from_manifold(&part.man);
                let pvn = vertex_normals(&pm);
                let pvis: Vec<f64> = pm.v.iter().map(|&p| ctx.visibility(dv(p))).collect();
                let t_sw = tick();
                let mut c = sweep(&ctx, &part.man, &pm, &pvis, &mut rep.candidates_scored);
                if std::env::var("KAKUDAI_DEBUG").is_ok() {
                    eprintln!("  sweep {} tris: {}", pm.t.len(), since(&t_sw));
                }
                let t_full = tick();
                // cheap score in the context of this part alone
                let cheap = |c: &Cand| s.w_part * (c.theta_a + c.theta_b) / ctx.theta0 + s.w_util * c.util_a.max(c.util_b) + s.w_seam * (c.seam + c.fut) + s.w_symmetry * c.sym + s.w_small * c.small + s.w_structure * c.stress;
                // progress: the bigger half needs fewer beds than the part. Cuts without it
                // (slivers) rank after all others, else their tiny seams won the cheap
                // ranking and filled the top_k: Spot at 773 mm shaved slivers off its hind
                // legs until max_parts (Tested)
                let progress = |c: &Cand| c.theta_a.max(c.theta_b) < part.theta - 1e-9;
                c.sort_by(|a, b| (!progress(a), cheap(a)).partial_cmp(&(!progress(b), cheap(b))).unwrap());
                // full terms for the best few, spread out
                let mut full: Vec<(Cand, bool)> = vec![];
                for cand in c.iter() {
                    if full.len() >= s.top_k {
                        break;
                    }
                    // diverse: skip planes close to an already chosen one
                    if full.iter().any(|(q, _)| plane_dist(&q.plane, &cand.plane, &part.man) < 0.05 * ctx.print_diag) {
                        continue;
                    }
                    let mut cc = cand.clone();
                    let frag = s.fragility && fragile(&ctx, &pm, &pvn, &cc.plane);
                    cc.conn = Some(connector_term(&ctx, &part.man, &cc.plane));
                    rep.candidates_full += 1;
                    full.push((cc, frag));
                }
                // Fragile planes are out, unless every plane that makes progress is
                // fragile: then keep those rather than cut slivers
                let ok_progress = full.iter().any(|(c, f)| !f && c.conn.unwrap().is_finite() && progress(c));
                let mut full: Vec<Cand> = full
                    .into_iter()
                    .map(|(mut c, f)| {
                        if f && (ok_progress || !progress(&c)) {
                            c.conn = Some(f64::INFINITY);
                        }
                        c
                    })
                    .collect();
                if full.iter().all(|c| !c.conn.unwrap().is_finite()) {
                    // nothing feasible: keep the cheapest anyway, connectors will fall back
                    if let Some(f) = full.first_mut() {
                        f.conn = Some(0.0);
                    }
                }
                full.retain(|c| c.conn.unwrap().is_finite());
                if std::env::var("KAKUDAI_DEBUG").is_ok() {
                    eprintln!("  full terms: {}", since(&t_full));
                }
                full
            });
            let mut cands = cands.clone();
            let approx = |c: &Cand| s.w_part * (c.theta_a + c.theta_b) / ctx.theta0 + s.w_util * c.util_a.max(c.util_b) + s.w_seam * (c.seam + c.fut) + s.w_symmetry * c.sym + s.w_small * c.small + s.w_structure * c.stress + s.w_connector * c.conn.unwrap_or(0.0);
            cands.sort_by(|a, b| approx(a).partial_cmp(&approx(b)).unwrap());
            // diverse set to expand (Chopper's pruning, applied before the splits)
            let mut pick: Vec<Cand> = vec![];
            for c in cands {
                if pick.iter().any(|q| plane_dist(&q.plane, &c.plane, &part.man) < 0.1 * ctx.print_diag) {
                    continue;
                }
                pick.push(c);
                if pick.len() >= s.beam_width.max(1) + 1 {
                    break;
                }
            }
            let cands = pick;
            let t_kids = tick();
            // expand
            let kid = |c: Cand| -> Vec<Tree> {
                let (above, below) = part.man.split_by_plane(manifold_rust::linalg::Vec3::new(c.plane.n[0], c.plane.n[1], c.plane.n[2]), c.plane.d);
                if below.is_empty() || above.is_empty() {
                    return vec![];
                }
                let mut nt = t.clone();
                let (b_id, a_id) = (nt.next_id, nt.next_id + 1);
                nt.next_id += 2;
                let pk = |side: &str| format!("{}|{:.6},{:.6},{:.6},{:.4}{side}", part.key, c.plane.n[0], c.plane.n[1], c.plane.n[2], c.plane.d);
                let mk = |id: usize, m: Manifold, key: String| PartSt { id, theta: ctx.theta(&m), vol: m.volume(), fits: crate::cut::fits_part(&m, bed), fut: ctx.part_future(&m), man: m, key };
                nt.parts.remove(pi);
                nt.parts.push(mk(b_id, below, pk("b")));
                nt.parts.push(mk(a_id, above, pk("a")));
                nt.plan.push((part.id, c.plane));
                nt.seam += c.seam;
                nt.sym += c.sym;
                nt.conn += c.conn.unwrap_or(0.0);
                nt.stress = nt.stress.max(c.stress);
                nt.rescore(&ctx);
                vec![nt]
            };
            let mut kids: Vec<Tree> = par_flat_map(cands, kid);
            kids.sort_by(|a, b| a.score.partial_cmp(&b.score).unwrap());
            if std::env::var("KAKUDAI_DEBUG").is_ok() {
                eprintln!("  kids {}: {}", kids.len(), since(&t_kids));
            }
            // diversity: drop a child whose new plane is close to a kept sibling's
            let mut kept: Vec<Tree> = vec![];
            for k in kids {
                let pl = k.plan.last().unwrap().1;
                if kept.iter().any(|q| plane_dist(&q.plan.last().unwrap().1, &pl, &part.man) < 0.1 * ctx.print_diag) {
                    continue;
                }
                kept.push(k);
                if kept.len() >= s.beam_width {
                    break;
                }
            }
            next.extend(kept);
        }
        next.sort_by(|a, b| a.score.partial_cmp(&b.score).unwrap());
        next.truncate(s.beam_width.max(1));
        if next.is_empty() {
            break;
        }
        log(format!("search step {}: best score {:.3}, {} parts", rep.steps, next[0].score, next[0].parts.len()));
        if std::env::var("KAKUDAI_DEBUG").is_ok() {
            for t in &next {
                let pl = t.plan.last().map(|x| x.1);
                eprintln!("   tree {:.3} thetas {:?} seam {:.3} sym {:.3} conn {:.3} last {:?}", t.score, t.parts.iter().map(|p| p.theta).collect::<Vec<_>>(), t.seam, t.sym, t.conn, pl.map(|p| (p.n.map(|x| (x * 100.0).round() / 100.0), p.d.round())));
            }
        }
        beam = next;
    }
    let best = beam.into_iter().filter(|t| t.done()).min_by(|a, b| a.score.partial_cmp(&b.score).unwrap());
    match best {
        Some(b) => {
            rep.score = b.score;
            let part: f64 = b.parts.iter().map(|p| p.theta).sum::<f64>() / ctx.theta0;
            rep.terms.insert("part".into(), part);
            rep.terms.insert("connector".into(), b.conn);
            rep.terms.insert("seam".into(), b.seam);
            rep.terms.insert("symmetry".into(), b.sym);
            rep.terms.insert("structure".into(), b.stress);
            (b.plan, rep)
        }
        None => (vec![], rep),
    }
}

/// Chooser that runs the beam search on one part and takes the first cut of
/// its best plan; falls back to the axis chooser when the search finds none.
/// Used to finish parts that user-given cuts left too big for the bed.
pub struct SearchChooser {
    pub settings: SearchSettings,
    pub conn_d: f64,
    pub wall: f64,
    pub protect: Vec<crate::cut::Protect>,
    pub max_parts: usize,
}

impl crate::cut::Chooser for SearchChooser {
    fn choose(&mut self, part: &Manifold, bed: [f64; 3]) -> Plane {
        let (plan, _) = search(part, bed, self.max_parts, &self.settings, self.conn_d, self.wall, &self.protect, &mut |_| {});
        match plan.first() {
            Some((_, p)) => *p,
            None => crate::cut::AxisChooser { protect: self.protect.clone() }.choose(part, bed),
        }
    }
}

/// Union of manifolds (helper for tests).
#[allow(dead_code)]
fn union_all(v: &[Manifold]) -> Manifold {
    Manifold::batch_boolean(v, OpType::Add)
}

#[cfg(test)]
mod tests {
    use super::*;
    use manifold_rust::linalg::Vec3;

    #[test]
    fn normal_count() {
        assert_eq!(normals(8).len(), 129);
    }

    #[test]
    fn jacobi() {
        let e = kakudai_orient::eigen3([[4.0, 1.0, 0.0], [1.0, 3.0, 0.0], [0.0, 0.0, 1.0]]);
        assert!(e[2][2].abs() > 0.999);
    }

    #[test]
    fn bar_search_fits_and_is_symmetric() {
        let bar = Manifold::cube(Vec3::new(500.0, 60.0, 60.0), false);
        let s = SearchSettings::default();
        let (plan, rep) = search(&bar, [250.0; 3], 50, &s, 3.0, 1.2, &[], &mut |_| {});
        assert!(!plan.is_empty());
        let sp = crate::cut::split_plan(&bar, [250.0; 3], 50, &plan, &mut crate::cut::AxisChooser::default(), &mut |_| {}).unwrap();
        assert!(sp.parts.iter().all(|(_, m)| crate::cut::fits_part(m, [250.0; 3])));
        // 500 mm on a 250 mm bed: one cut in the middle
        assert_eq!(sp.parts.len(), 2, "{:?}", plan);
        assert!((plan[0].1.d.abs() - 250.0).abs() < 1e-6, "{:?}", plan);
        assert!(rep.symmetry_plane.is_some());
    }

    #[test]
    fn sweep_area_matches_section() {
        let cube = Manifold::cube(Vec3::new(100.0, 50.0, 40.0), false);
        let m = from_manifold(&cube);
        let bvh = Bvh::build(&m);
        let s = SearchSettings { subdivisions: 1, ..Default::default() };
        let ctx = Ctx {
            s: &s,
            bed_sorted: [60.0, 60.0, 60.0],
            v_print: 216000.0,
            print_diag: 104.0,
            diag: 120.0,
            theta0: 2.0,
            v_total: 200000.0,
            bvh,
            vis: PointGrid::new(vec![[0.0; 3]], 1.0),
            vis_val: vec![1.0],
            sym: None,
            protect: vec![],
            mean_vis: 1.0,
            normals: vec![[1.0, 0.0, 0.0]],
            conn_r: 1.5,
            wall: 1.2,
        };
        let vis = vec![1.0; m.v.len()];
        let mut n = 0;
        let c = sweep(&ctx, &cube, &m, &vis, &mut n);
        let x50 = c.iter().find(|c| c.plane.n[0] > 0.99 && (c.plane.d - 50.0).abs() < 1e-6).unwrap();
        // halves are 50 x 50 x 40: one print volume each, util = 1 - 100000/216000
        assert_eq!((x50.theta_a, x50.theta_b), (1.0, 1.0));
        assert!((x50.util_b - (1.0 - 100000.0 / 216000.0)).abs() < 1e-6, "{}", x50.util_b);
        // seam: perimeter 180 mm, fully visible
        assert!((x50.seam * 120.0 - 180.0).abs() < 1e-6, "{}", x50.seam * 120.0);
    }
}

#[cfg(test)]
mod rot_probe {
    /// KAKUDAI_ROT=house.stl cargo test --release -p kakudai-core rot_probe -- --nocapture
    #[test]
    fn house_rotation() {
        let Ok(p) = std::env::var("KAKUDAI_ROT") else { return };
        let m = crate::load::load_stl(&std::fs::read(&p).unwrap());
        for deg in [0.0f64, 7.0, 17.0, 33.0, -25.0] {
            let (s, c) = deg.to_radians().sin_cos();
            let v: Vec<[f32; 3]> = m.v.iter().map(|p| [(p[0] as f64 * c - p[1] as f64 * s) as f32, (p[0] as f64 * s + p[1] as f64 * c) as f32, p[2]]).collect();
            let t = std::time::Instant::now();
            let r = kakudai_orient::dominant_z_rotation(&v, &m.t, 0.3);
            println!("rotated {deg}: found {:.2} conf {:.2} {:?} in {:?}", r.angle_deg, r.confidence, r.method, t.elapsed());
        }
    }
}
