//! Resin printing (M5): hollow the model to a wall thickness and add drain
//! and vent holes to parts whose cavity is closed.
//!
//! Cavity: voxelise the solid (inside test per voxel column: one ray along X,
//! all hits from the BVH, parity fill), exact Euclidean distance transform of
//! the inside voxels to the nearest outside voxel (Felzenszwalb and
//! Huttenlocher, linear time), then Manifold's `level_set` at depth = wall
//! thickness on the trilinear distance field. The cavity is subtracted before
//! cutting, so cut parts are open shells (they drain through the cut faces)
//! and only parts with a fully enclosed cavity need holes.

use crate::bvh::Bvh;
use crate::cut::bbox;
use crate::mesh::Mesh;
use manifold_rust::linalg::Vec3;
use manifold_rust::manifold::Manifold;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct HollowSettings {
    /// wall thickness, mm
    pub wall_mm: f64,
    /// voxel size of the distance field; None = wall / 2, at most 256 voxels along the longest side
    pub voxel_mm: Option<f64>,
    /// drain hole diameter, mm (0 = no holes)
    pub drain_mm: f64,
    /// also drill a vent hole at the top of each closed cavity
    pub vent: bool,
}

impl Default for HollowSettings {
    fn default() -> Self {
        HollowSettings { wall_mm: 2.5, voxel_mm: None, drain_mm: 3.5, vent: true }
    }
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct HollowReport {
    pub wall_mm: f64,
    pub voxel_mm: f64,
    pub grid: [usize; 3],
    pub cavity_mm3: f64,
    pub solid_mm3: f64,
}

/// Squared 1D distance transform (Felzenszwalb and Huttenlocher) of f in place.
fn edt1(f: &mut [f32], v: &mut [usize], z: &mut [f32], d: &mut [f32]) {
    let n = f.len();
    let mut k = 0usize;
    v[0] = 0;
    z[0] = f32::NEG_INFINITY;
    z[1] = f32::INFINITY;
    for q in 1..n {
        loop {
            let p = v[k];
            let s = ((f[q] + (q * q) as f32) - (f[p] + (p * p) as f32)) / (2.0 * (q as f32 - p as f32));
            if s <= z[k] && k > 0 {
                k -= 1;
                continue;
            }
            if s <= z[k] {
                // k == 0: replace
                v[0] = q;
                z[0] = f32::NEG_INFINITY;
                z[1] = f32::INFINITY;
                break;
            }
            k += 1;
            v[k] = q;
            z[k] = s;
            z[k + 1] = f32::INFINITY;
            break;
        }
    }
    k = 0;
    for q in 0..n {
        while z[k + 1] < q as f32 {
            k += 1;
        }
        let p = v[k];
        d[q] = ((q as f32 - p as f32).powi(2)) + f[p];
    }
    f.copy_from_slice(&d[..n]);
}

/// Inside voxels and the distance (mm) of each to the nearest outside voxel.
struct Field {
    lo: [f64; 3],
    vox: f64,
    n: [usize; 3],
    dist: Vec<f32>,
}

impl Field {
    #[inline]
    fn at(&self, x: usize, y: usize, z: usize) -> f32 {
        self.dist[(z * self.n[1] + y) * self.n[0] + x]
    }
    /// Trilinear interpolation at a point (outside the grid: 0).
    fn sample(&self, p: [f64; 3]) -> f64 {
        let mut i = [0usize; 3];
        let mut f = [0f64; 3];
        for k in 0..3 {
            let g = (p[k] - self.lo[k]) / self.vox - 0.5;
            if g < 0.0 || g >= (self.n[k] - 1) as f64 {
                return 0.0;
            }
            i[k] = g.floor() as usize;
            f[k] = g - i[k] as f64;
        }
        let mut acc = 0.0;
        for dz in 0..2 {
            for dy in 0..2 {
                for dx in 0..2 {
                    let w = (if dx == 1 { f[0] } else { 1.0 - f[0] }) * (if dy == 1 { f[1] } else { 1.0 - f[1] }) * (if dz == 1 { f[2] } else { 1.0 - f[2] });
                    acc += w * self.at(i[0] + dx, i[1] + dy, i[2] + dz) as f64;
                }
            }
        }
        acc
    }
}

fn field(mesh: &Mesh, vox: f64) -> Field {
    let (lo, hi) = mesh.bounds();
    let lo = [0, 1, 2].map(|k| lo[k] - 2.0 * vox);
    let n: [usize; 3] = [0, 1, 2].map(|k| (((hi[k] + 2.0 * vox) - lo[k]) / vox).ceil() as usize + 1);
    let bvh = Bvh::build(mesh);
    let total = n[0] * n[1] * n[2];
    // inside test: parity along +X for every (y, z) column, slightly jittered off the grid
    let big = 1e30f32;
    let mut f = vec![0f32; total];
    let mut hits = vec![];
    for zi in 0..n[2] {
        for yi in 0..n[1] {
            let y = lo[1] + (yi as f64 + 0.5) * vox + 1.3e-4 * vox;
            let z = lo[2] + (zi as f64 + 0.5) * vox + 0.7e-4 * vox;
            hits.clear();
            bvh.hits([lo[0] as f32, y as f32, z as f32], [1.0, 1.7e-5, 2.3e-5], &mut hits);
            if hits.is_empty() {
                continue;
            }
            hits.sort_by(|a, b| a.partial_cmp(b).unwrap());
            hits.dedup_by(|a, b| (*a - *b).abs() < 1e-5);
            let mut inside = false;
            let mut h = 0;
            for xi in 0..n[0] {
                let x = (xi as f64 + 0.5) * vox;
                while h < hits.len() && (hits[h] as f64) < x {
                    inside = !inside;
                    h += 1;
                }
                if inside {
                    f[(zi * n[1] + yi) * n[0] + xi] = big;
                }
            }
        }
    }
    // squared EDT along x, y, z
    let m = n[0].max(n[1]).max(n[2]);
    let (mut v, mut zz, mut d) = (vec![0usize; m], vec![0f32; m + 1], vec![0f32; m]);
    let mut line = vec![0f32; m];
    for z in 0..n[2] {
        for y in 0..n[1] {
            let s = (z * n[1] + y) * n[0];
            edt1(&mut f[s..s + n[0]], &mut v, &mut zz, &mut d);
        }
    }
    for z in 0..n[2] {
        for x in 0..n[0] {
            for y in 0..n[1] {
                line[y] = f[(z * n[1] + y) * n[0] + x];
            }
            edt1(&mut line[..n[1]], &mut v, &mut zz, &mut d);
            for y in 0..n[1] {
                f[(z * n[1] + y) * n[0] + x] = line[y];
            }
        }
    }
    for y in 0..n[1] {
        for x in 0..n[0] {
            for z in 0..n[2] {
                line[z] = f[(z * n[1] + y) * n[0] + x];
            }
            edt1(&mut line[..n[2]], &mut v, &mut zz, &mut d);
            for z in 0..n[2] {
                f[(z * n[1] + y) * n[0] + x] = line[z];
            }
        }
    }
    // distance to the nearest outside voxel centre is half a voxel past the surface
    let dist = f.iter().map(|&q| if q > 0.0 { q.sqrt() * vox as f32 - 0.5 * vox as f32 } else { 0.0 }).collect();
    Field { lo, vox, n, dist }
}

/// The cavity of a solid hollowed to `wall` mm (None if nothing is left inside).
pub fn cavity(mesh: &Mesh, s: &HollowSettings) -> (Option<Manifold>, HollowReport) {
    let size = mesh.size();
    let longest = size.iter().cloned().fold(0.0, f64::max);
    let vox = s.voxel_mm.unwrap_or_else(|| (s.wall_mm / 2.0).max(longest / 256.0));
    let fd = field(mesh, vox);
    let mut rep = HollowReport { wall_mm: s.wall_mm, voxel_mm: vox, grid: fd.n, ..Default::default() };
    let hi = [0, 1, 2].map(|k| fd.lo[k] + fd.n[k] as f64 * vox);
    let bounds = manifold_rust::types::Box { min: Vec3::new(fd.lo[0], fd.lo[1], fd.lo[2]), max: Vec3::new(hi[0], hi[1], hi[2]) };
    // positive inside: depth minus the wall; the surface is depth = wall
    let cav = Manifold::level_set_with_level(|p: Vec3| fd.sample([p.x, p.y, p.z]), bounds, vox * 1.2, s.wall_mm);
    if cav.is_empty() || cav.volume() < 1.0 {
        return (None, rep);
    }
    // drop small bubbles the level set leaves where the depth just reaches the
    // wall (they would be closed resin traps inside the wall)
    let pieces = cav.decompose();
    let biggest = pieces.iter().map(|p| p.volume()).fold(0.0, f64::max);
    let keep: Vec<Manifold> = pieces.into_iter().filter(|p| p.volume() >= (0.01 * biggest).min(1000.0)).collect();
    let cav = Manifold::batch_boolean(&keep, manifold_rust::types::OpType::Add);
    rep.cavity_mm3 = cav.volume();
    (Some(cav), rep)
}

/// Surface components of a mesh (faces joined through shared positions).
fn surface_components(m: &Mesh) -> Vec<Vec<usize>> {
    let mut parent: Vec<usize> = (0..m.v.len()).collect();
    fn find(p: &mut [usize], mut x: usize) -> usize {
        while p[x] != x {
            p[x] = p[p[x]];
            x = p[x];
        }
        x
    }
    for t in &m.t {
        let a = find(&mut parent, t[0] as usize);
        for &j in &t[1..] {
            let b = find(&mut parent, j as usize);
            if a != b {
                parent[b] = a;
            }
        }
    }
    let mut groups: HashMap<usize, Vec<usize>> = HashMap::new();
    for (i, t) in m.t.iter().enumerate() {
        let r = find(&mut parent, t[0] as usize);
        groups.entry(r).or_default().push(i);
    }
    groups.into_values().collect()
}

/// Drain (lowest point) and vent (highest point) holes for every cavity of a
/// part that is closed (an inner surface not reaching the outside). Returns
/// the hole cutters and their (bottom, top) points.
pub fn drain_holes(part: &Manifold, s: &HollowSettings) -> Vec<(Manifold, [f64; 3])> {
    if s.drain_mm <= 0.0 {
        return vec![];
    }
    let m = crate::cut::from_manifold(part);
    let comps = surface_components(&m);
    if comps.len() < 2 {
        return vec![];
    }
    let (plo, phi) = bbox(part);
    // the component with the largest box is the outer skin of its body; one
    // whose box lies inside another's is a closed cavity wall
    let boxes: Vec<([f64; 3], [f64; 3])> = comps
        .iter()
        .map(|c| {
            let mut lo = [f64::INFINITY; 3];
            let mut hi = [f64::NEG_INFINITY; 3];
            for &f in c {
                for &i in &m.t[f] {
                    let p = m.v[i as usize];
                    for k in 0..3 {
                        lo[k] = lo[k].min(p[k] as f64);
                        hi[k] = hi[k].max(p[k] as f64);
                    }
                }
            }
            (lo, hi)
        })
        .collect();
    let mut out = vec![];
    let r = s.drain_mm / 2.0;
    for (ci, c) in comps.iter().enumerate() {
        let (lo, hi) = boxes[ci];
        let enclosed = boxes.iter().enumerate().any(|(j, (l2, h2))| j != ci && (0..3).all(|k| l2[k] < lo[k] - 1e-6 && h2[k] > hi[k] + 1e-6));
        // only real cavities: small closed pockets (e.g. between a lip and a curved
        // wall, Tested: up to about 10 x 6 x 5 mm) are not drained
        let diag = ((hi[0] - lo[0]).powi(2) + (hi[1] - lo[1]).powi(2) + (hi[2] - lo[2]).powi(2)).sqrt();
        // enclosed volume of this inner surface (it faces inward, so its signed volume is negative)
        let vol: f64 = -c.iter().map(|&f| {
            let [a, b, cc] = m.t[f].map(|i| crate::mesh::d(m.v[i as usize]));
            crate::mesh::dot(a, crate::mesh::cross(b, cc)) / 6.0
        }).sum::<f64>();
        if !enclosed || diag < 4.0 * s.drain_mm || vol < 1000.0 {
            continue;
        }
        // lowest and highest vertex of the cavity wall
        let mut low = [0.0, 0.0, f64::INFINITY];
        let mut top = [0.0, 0.0, f64::NEG_INFINITY];
        for &f in c {
            for &i in &m.t[f] {
                let p = crate::mesh::d(m.v[i as usize]);
                if p[2] < low[2] {
                    low = p;
                }
                if p[2] > top[2] {
                    top = p;
                }
            }
        }
        // drain: from inside the cavity down through the bottom wall
        let h = low[2] - plo[2] + 2.0 * r + 1.0;
        out.push((Manifold::cylinder(h, r, r, 32).translate(Vec3::new(low[0], low[1], plo[2] - 1.0)), low));
        if s.vent {
            let h = phi[2] - top[2] + 2.0 * r + 1.0;
            out.push((Manifold::cylinder(h, r, r, 32).translate(Vec3::new(top[0], top[1], top[2] - 2.0 * r)), top));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edt_line() {
        let big = 1e30f32;
        let mut f = vec![0.0, big, big, big, big, 0.0];
        let (mut v, mut z, mut d) = (vec![0; 6], vec![0.0; 7], vec![0.0; 6]);
        edt1(&mut f, &mut v, &mut z, &mut d);
        assert_eq!(f, vec![0.0, 1.0, 4.0, 4.0, 1.0, 0.0]);
    }

    #[test]
    fn hollow_cube_with_holes() {
        let cube = Manifold::cube(Vec3::new(60.0, 60.0, 60.0), false);
        let m = crate::cut::from_manifold(&cube);
        let s = HollowSettings { wall_mm: 3.0, ..Default::default() };
        let (cav, rep) = cavity(&m, &s);
        let cav = cav.expect("cavity");
        // cavity about 54^3 (voxel-level accuracy)
        let want = 54.0f64.powi(3);
        assert!((rep.cavity_mm3 / want - 1.0).abs() < 0.08, "{} vs {want}", rep.cavity_mm3);
        let shell = cube.difference(&cav);
        let holes = drain_holes(&shell, &s);
        assert_eq!(holes.len(), 2, "drain and vent");
        let drilled = holes.iter().fold(shell.clone(), |a, (h, _)| a.difference(h));
        // drilled through: the cavity now connects to the outside, one surface left
        assert_eq!(surface_components(&crate::cut::from_manifold(&drilled)).len(), 1);
    }
}
