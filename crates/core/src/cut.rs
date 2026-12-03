//! Manifold import (engine chosen once), planes and section frames, and the
//! BSP split: a part that misses the print volume is cut by a plane chosen by
//! a `Chooser` (axis-only for the fast result, beam search in `search.rs`),
//! until every part fits. The assembly order is the reverse of the cut order.
//! Cross-sections near each cut are kept for connector placement.

use crate::mesh::{cross, dot, norm, Mesh};
use manifold_rust::cross_section::CrossSection;
use manifold_rust::linalg::{Mat3x4, Vec3};
use manifold_rust::manifold::Manifold;
use manifold_rust::types::{BooleanConfig, BooleanEngine, Error, MeshGL};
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
    let mut m = Mesh {
        v: g.vert_properties.chunks_exact(np).map(|c| [c[0], c[1], c[2]]).collect(),
        t: g.tri_verts.chunks_exact(3).map(|c| [c[0], c[1], c[2]]).collect(),
    };
    m.weld_clean();
    m
}

/// Import into Manifold. Strict import first; a mesh that is not a clean
/// 2-manifold goes through the robust import. `self_intersecting` (from the
/// repair scan, `repair::self_intersections`, 3x faster than Manifold's own on
/// 1 M triangles, Tested) picks the engine for every later boolean, set as the
/// process default: Exact for a clean mesh, Robust otherwise (about 10x slower).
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
    BooleanConfig::set_default_engine(engine);
    let volume_mm3 = man.volume();
    Ok(Solid { man, engine, report: KernelReport { import, self_intersections: si, engine: format!("{engine:?}"), volume_mm3 } })
}

/// Plane n . p = d, n unit length. "Above" is the +n side.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Plane {
    pub n: [f64; 3],
    pub d: f64,
}

impl Plane {
    pub fn new(n: [f64; 3], d: f64) -> Plane {
        let l = norm(n);
        Plane { n: n.map(|x| x / l), d: d / l }
    }
    pub fn axis(axis: usize, at: f64) -> Plane {
        let mut n = [0.0; 3];
        n[axis] = 1.0;
        Plane { n, d: at }
    }
    #[inline]
    pub fn dist(&self, p: [f64; 3]) -> f64 {
        dot(self.n, p) - self.d
    }
    /// "X", "Y", "Z" for axis planes, else "tilted".
    pub fn label(&self) -> String {
        for k in 0..3 {
            if (self.n[k].abs() - 1.0).abs() < 1e-12 {
                return ["X", "Y", "Z"][k].to_string();
            }
        }
        "tilted".to_string()
    }
    /// Right-handed frame (u, v, n), u x v = n. Axis planes get (Y,Z), (Z,X), (X,Y).
    pub fn frame(&self) -> ([f64; 3], [f64; 3]) {
        let n = self.n;
        let k = (0..3).min_by(|&a, &b| n[a].abs().partial_cmp(&n[b].abs()).unwrap()).unwrap();
        // the axis after the normal's main axis, cyclically, so axis planes get the frames above
        let main = (0..3).max_by(|&a, &b| n[a].abs().partial_cmp(&n[b].abs()).unwrap()).unwrap();
        let r = if (n[main].abs() - 1.0).abs() < 1e-12 {
            let mut r = [0.0; 3];
            r[(main + 1) % 3] = 1.0;
            r
        } else {
            let mut r = [0.0; 3];
            r[k] = 1.0;
            r
        };
        // u = r projected off n
        let rn = dot(r, n);
        let u = [r[0] - rn * n[0], r[1] - rn * n[1], r[2] - rn * n[2]];
        let lu = norm(u);
        let u = u.map(|x| x / lu);
        let v = cross(n, u);
        (u, v)
    }
    /// Point on the plane from section coordinates.
    pub fn point(&self, s: f64, t: f64, h: f64) -> [f64; 3] {
        let (u, v) = self.frame();
        [0, 1, 2].map(|k| s * u[k] + t * v[k] + (self.d + h) * self.n[k])
    }
    /// Section coordinates (s, t, height above the plane) of a 3D point.
    pub fn local(&self, p: [f64; 3]) -> [f64; 3] {
        let (u, v) = self.frame();
        [dot(p, u), dot(p, v), self.dist(p)]
    }
    /// Matrix mapping world to (u, v, n) coordinates.
    pub fn to_local(&self) -> Mat3x4 {
        let (u, v) = self.frame();
        let n = self.n;
        Mat3x4 { x: Vec3::new(u[0], v[0], n[0]), y: Vec3::new(u[1], v[1], n[1]), z: Vec3::new(u[2], v[2], n[2]), w: Vec3::new(0.0, 0.0, 0.0) }
    }
    /// Matrix mapping (u, v, n) coordinates back to world, shifted by `h` along n
    /// from the plane (local z = 0 lands on the plane + h).
    pub fn to_world(&self, h: f64) -> Mat3x4 {
        let (u, v) = self.frame();
        let n = self.n;
        let o = [0, 1, 2].map(|k| (self.d + h) * n[k]);
        Mat3x4 { x: Vec3::new(u[0], u[1], u[2]), y: Vec3::new(v[0], v[1], v[2]), z: Vec3::new(n[0], n[1], n[2]), w: Vec3::new(o[0], o[1], o[2]) }
    }
}

/// Section heights kept around each cut, mm from the plane (negative = below).
pub const SECTION_LEVELS: [f64; 18] = [-9.0, -8.0, -7.0, -6.0, -5.0, -4.0, -3.0, -2.0, -1.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0];
/// Height of the "at the plane" sections, each side.
pub const FACE_EPS: f64 = 0.02;

/// Cross-sections of the parent solid around a cut, in the plane frame.
pub struct Sections {
    /// at the plane (just below; the cut face)
    pub face: CrossSection,
    /// (height, section) for SECTION_LEVELS
    pub levels: Vec<(f64, CrossSection)>,
}

pub fn sections(m: &Manifold, p: &Plane) -> Sections {
    let l = m.transform(&p.to_local());
    let face = l.slice(p.d - FACE_EPS);
    let levels = SECTION_LEVELS.iter().map(|&h| (h, l.slice(p.d + h))).collect();
    Sections { face, levels }
}

/// Fits the box `bed` (W, D, H) in some axis-aligned orientation.
pub fn fits(size: [f64; 3], bed: [f64; 3]) -> bool {
    let mut s = size;
    let mut b = bed;
    s.sort_by(|a, b| b.partial_cmp(a).unwrap());
    b.sort_by(|a, b| b.partial_cmp(a).unwrap());
    (0..3).all(|k| s[k] <= b[k] + 1e-9)
}

/// Minimum oriented bounding box of a solid (from its convex hull's vertices).
pub fn part_obb(m: &Manifold) -> kakudai_orient::Obb {
    let h = Manifold::hull_manifolds(std::slice::from_ref(m));
    let src = if h.is_empty() { m } else { &h };
    let g = src.get_mesh_gl(0);
    let np = g.num_prop as usize;
    let pts: Vec<[f64; 3]> = g.vert_properties.chunks_exact(np).map(|c| [c[0] as f64, c[1] as f64, c[2] as f64]).collect();
    kakudai_orient::min_obb_with(&pts, 4)
}

/// The part fits the bed upright-axis aligned or in its minimum-OBB frame.
pub fn fits_part(m: &Manifold, bed: [f64; 3]) -> bool {
    fits(size_of(m), bed) || kakudai_orient::fits(part_obb(m).size, bed)
}

/// How much the part misses the bed: max over sorted extents of extent/bed,
/// with the axis that needs cutting and how many pieces it needs along it.
pub fn overflow(size: [f64; 3], bed: [f64; 3]) -> (f64, usize, usize) {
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
    pub axis: String,
    pub plane: Plane,
    /// node ids: the part that was cut, and its two halves (below = -n side, above = +n side)
    pub parent: usize,
    pub below: usize,
    pub above: usize,
}

/// BSP node: the root is the whole model; a cut node has two children.
#[derive(Clone, Debug, Serialize)]
pub struct Node {
    pub parent: Option<usize>,
    /// index into `Split::cuts` of the cut that split this node
    pub cut: Option<usize>,
}

pub struct Split {
    /// final parts: (node id, solid)
    pub parts: Vec<(usize, Manifold)>,
    pub cuts: Vec<Cut>,
    pub nodes: Vec<Node>,
    /// sections around each cut (same order as `cuts`)
    pub sections: Vec<Sections>,
    pub warnings: Vec<String>,
}

impl Split {
    /// Leaf containing point `p` under node `id` (follows the cut planes).
    pub fn leaf_at(&self, mut id: usize, p: [f64; 3]) -> usize {
        while let Some(c) = self.nodes[id].cut {
            let cut = &self.cuts[c];
            id = if cut.plane.dist(p) < 0.0 { cut.below } else { cut.above };
        }
        id
    }
    /// True if `id` is `anc` or below it.
    pub fn descends(&self, mut id: usize, anc: usize) -> bool {
        loop {
            if id == anc {
                return true;
            }
            match self.nodes[id].parent {
                Some(p) => id = p,
                None => return false,
            }
        }
    }
}

impl Split {
    /// Leaf nodes at or below `node`.
    pub fn leaves(&self, node: usize) -> Vec<usize> {
        match self.nodes[node].cut {
            None => vec![node],
            Some(c) => {
                let mut v = self.leaves(self.cuts[c].below);
                v.extend(self.leaves(self.cuts[c].above));
                v
            }
        }
    }
    /// `m` trimmed to the cell of `leaf` inside node `from` (the half-spaces of
    /// the cuts between them, moved `inset` mm inward), so geometry added near
    /// one cut stays in one part. A small inset keeps it off the other cut faces
    /// (coplanar faces would pinch in the STL, Tested).
    pub fn clip_to_leaf(&self, m: &Manifold, from: usize, leaf: usize, inset: f64) -> Manifold {
        let mut r = m.clone();
        let mut id = leaf;
        while id != from {
            let Some(p) = self.nodes[id].parent else { break };
            let c = &self.cuts[self.nodes[p].cut.unwrap()];
            let n = c.plane.n;
            r = if id == c.below {
                r.trim_by_plane(Vec3::new(-n[0], -n[1], -n[2]), -c.plane.d + inset)
            } else {
                r.trim_by_plane(Vec3::new(n[0], n[1], n[2]), c.plane.d + inset)
            };
            id = p;
        }
        r
    }
}

pub fn bbox(m: &Manifold) -> ([f64; 3], [f64; 3]) {
    let b = m.bounding_box();
    ([b.min.x, b.min.y, b.min.z], [b.max.x, b.max.y, b.max.z])
}

pub fn size_of(m: &Manifold) -> [f64; 3] {
    let (lo, hi) = bbox(m);
    [0, 1, 2].map(|k| hi[k] - lo[k])
}

/// Picks the plane for a part that does not fit.
pub trait Chooser {
    fn choose(&mut self, part: &Manifold, bed: [f64; 3]) -> Plane;
}

/// An area the user painted: a sphere on the surface (scaled model mm). Cost
/// per mm of seam at a point: weight x (1 - distance / radius). Positive
/// weight = "do not cut here" (default 10); negative = "cut here" (e.g. -3,
/// cheaper than any unpainted seam, whose cost is its visibility, 0 to 1).
#[derive(Clone, Debug, Serialize, serde::Deserialize)]
pub struct Protect {
    pub center: [f64; 3],
    pub radius: f64,
    #[serde(default = "protect_weight")]
    pub weight: f64,
}

fn protect_weight() -> f64 {
    10.0
}

/// Summed protection cost at `p`.
pub fn protect_cost(zones: &[Protect], p: [f64; 3]) -> f64 {
    zones
        .iter()
        .map(|z| {
            let d = crate::mesh::norm(crate::mesh::sub(p, z.center));
            if d < z.radius { z.weight * (1.0 - d / z.radius) } else { 0.0 }
        })
        .sum()
}

/// Fast first result: axis plane along the axis that misses the bed most, at
/// floor(k/2)/k of the part's length (k = pieces needed along it). With
/// protected zones, the plane slides up to a quarter piece either way to
/// stay clear of them.
#[derive(Default)]
pub struct AxisChooser {
    pub protect: Vec<Protect>,
}

impl Chooser for AxisChooser {
    fn choose(&mut self, m: &Manifold, bed: [f64; 3]) -> Plane {
        let (lo, hi) = bbox(m);
        let (r, axis, k) = overflow(size_of(m), bed);
        let len = hi[axis] - lo[axis];
        let j = k / 2;
        let t0 = lo[axis] + len * j as f64 / k as f64;
        let near: Vec<&Protect> = self
            .protect
            .iter()
            .filter(|z| (0..3).all(|q| z.center[q] > lo[q] - z.radius && z.center[q] < hi[q] + z.radius))
            .collect();
        if near.is_empty() {
            return Plane::axis(axis, t0);
        }
        let cost = |t: f64| -> f64 {
            near.iter().map(|z| {
                let dd = (z.center[axis] - t).abs();
                if dd < z.radius { z.weight * (1.0 - dd / z.radius) } else { 0.0 }
            }).sum()
        };
        // keep the piece counts: the lower side holds j bed lengths b, the upper k - j
        let b = len / r;
        let (w0, w1) = (lo[axis] + (len - (k - j) as f64 * b).max(0.0), lo[axis] + (j as f64 * b).min(len));
        let (w0, w1) = (w0.max(t0 - 0.25 * len / k as f64), w1.min(t0 + 0.25 * len / k as f64));
        let mut best = (cost(t0), 0.0f64, t0);
        let steps = (w1 - w0).ceil().max(1.0) as i64;
        for i in 0..=steps {
            let t = w0 + (w1 - w0) * i as f64 / steps as f64;
            let c = cost(t);
            if c < best.0 - 1e-9 || (c <= best.0 + 1e-9 && (t - t0).abs() < best.1.abs()) {
                best = (c, t - t0, t);
            }
        }
        Plane::axis(axis, best.2)
    }
}

/// Split `solid` until every part fits `bed` (already shrunk by any margin),
/// always cutting the part that misses the bed the most. `log` gets one line per cut.
pub fn split(solid: &Manifold, bed: [f64; 3], max_parts: usize, chooser: &mut dyn Chooser, log: &mut dyn FnMut(String)) -> Result<Split, String> {
    split_plan(solid, bed, max_parts, &[], chooser, log)
}

/// Same, but first apply `plan` (parent node id, plane) in order, e.g. cuts
/// found on a proxy mesh; parts that still miss the bed then go to `chooser`.
pub fn split_plan(solid: &Manifold, bed: [f64; 3], max_parts: usize, plan: &[(usize, Plane)], chooser: &mut dyn Chooser, log: &mut dyn FnMut(String)) -> Result<Split, String> {
    let mut parts: Vec<(usize, Manifold)> = vec![(0, solid.clone())];
    let mut nodes = vec![Node { parent: None, cut: None }];
    let mut cuts = vec![];
    let mut secs = vec![];
    let mut warnings = vec![];
    let mut plan_i = 0;
    let mut fit_cache: std::collections::HashMap<usize, bool> = std::collections::HashMap::new();
    loop {
        if plan_i < plan.len() {
            let (pid, plane) = plan[plan_i];
            plan_i += 1;
            let Some(i) = parts.iter().position(|(id, _)| *id == pid) else {
                return Err(format!("planned cut {plan_i}: part {pid} not found"));
            };
            let (id, m) = parts.swap_remove(i);
            let (b_id, a_id, below, above) = do_cut(&m, id, plane, &mut nodes, &mut cuts, &mut secs, log)?;
            parts.push((b_id, below));
            parts.push((a_id, above));
            continue;
        }
        let mut worst: Option<(usize, f64)> = None;
        for (i, (id, m)) in parts.iter().enumerate() {
            let s = size_of(m);
            let ok = *fit_cache.entry(*id).or_insert_with(|| fits_part(m, bed));
            if ok {
                continue;
            }
            let (r, _, _) = overflow(s, bed);
            if worst.is_none_or(|w| r > w.1) {
                worst = Some((i, r));
            }
        }
        let Some((i, _)) = worst else { break };
        if parts.len() >= max_parts {
            return Err(format!("more than {max_parts} parts needed; use a smaller size or a bigger printer"));
        }
        let (id, m) = parts.swap_remove(i);
        let plane = chooser.choose(&m, bed);
        let (b_id, a_id, below, above) = do_cut(&m, id, plane, &mut nodes, &mut cuts, &mut secs, log)?;
        parts.push((b_id, below));
        parts.push((a_id, above));
    }
    for (id, m) in &parts {
        if m.status() != Error::NoError {
            warnings.push(format!("node {id}: kernel status {:?}", m.status()));
        }
    }
    Ok(Split { parts, cuts, nodes, sections: secs, warnings })
}

#[allow(clippy::type_complexity)]
fn do_cut(m: &Manifold, id: usize, plane: Plane, nodes: &mut Vec<Node>, cuts: &mut Vec<Cut>, secs: &mut Vec<Sections>, log: &mut dyn FnMut(String)) -> Result<(usize, usize, Manifold, Manifold), String> {
    let (above, below) = m.split_by_plane(Vec3::new(plane.n[0], plane.n[1], plane.n[2]), plane.d);
    let label = plane.label();
    if below.is_empty() || above.is_empty() {
        return Err(format!("cut {} ({label}) left an empty side (status {:?} / {:?})", cuts.len() + 1, below.status(), above.status()));
    }
    secs.push(sections(m, &plane));
    let (b_id, a_id) = (nodes.len(), nodes.len() + 1);
    nodes[id].cut = Some(cuts.len());
    nodes.push(Node { parent: Some(id), cut: None });
    nodes.push(Node { parent: Some(id), cut: None });
    let at = if label == "tilted" { format!("n ({:.3}, {:.3}, {:.3}) d {:.1}", plane.n[0], plane.n[1], plane.n[2], plane.d) } else { format!("{:.1} mm", plane.d) };
    log(format!("cut {} {label} at {at}: {} + {} triangles", cuts.len() + 1, below.num_tri(), above.num_tri()));
    cuts.push(Cut { index: cuts.len() + 1, axis: label, plane, parent: id, below: b_id, above: a_id });
    Ok((b_id, a_id, below, above))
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
    fn frames_right_handed() {
        for p in [Plane::axis(0, 1.0), Plane::axis(1, 2.0), Plane::axis(2, 3.0), Plane::new([0.3, -0.5, 0.8], 4.0)] {
            let (u, v) = p.frame();
            let w = cross(u, v);
            assert!((0..3).all(|k| (w[k] - p.n[k]).abs() < 1e-12));
            let q = p.point(1.5, -2.0, 0.5);
            let l = p.local(q);
            assert!((l[0] - 1.5).abs() < 1e-9 && (l[1] + 2.0).abs() < 1e-9 && (l[2] - 0.5).abs() < 1e-9);
        }
        assert_eq!(Plane::axis(0, 0.0).frame(), ([0.0, 1.0, 0.0], [0.0, 0.0, 1.0]));
    }

    #[test]
    fn axis_cut_moves_into_preferred_zone() {
        let bar = Manifold::cube(Vec3::new(40.0, 40.0, 450.0), false);
        let z = Protect { center: [20.0, 40.0, 240.0], radius: 15.0, weight: -3.0 };
        let p = AxisChooser { protect: vec![z] }.choose(&bar, [250.0; 3]);
        assert!((p.d - 240.0).abs() < 1.0, "{p:?}");
    }

    #[test]
    fn axis_cut_avoids_protected_zone() {
        // 450 mm bar, 250 mm bed: the middle cut at 225 may move within [200, 250]
        let bar = Manifold::cube(Vec3::new(40.0, 40.0, 450.0), false);
        let z = Protect { center: [20.0, 40.0, 225.0], radius: 15.0, weight: 10.0 };
        let mut ch = AxisChooser { protect: vec![z] };
        let p = ch.choose(&bar, [250.0; 3]);
        assert!((p.d - 225.0).abs() >= 15.0 - 1e-9 && p.d >= 200.0 - 1e-9 && p.d <= 250.0 + 1e-9, "{p:?}");
        let s = split(&bar, [250.0; 3], 10, &mut ch, &mut |_| {}).unwrap();
        assert_eq!(s.parts.len(), 2);
        assert_eq!(Plane::axis(2, 0.0).frame(), ([1.0, 0.0, 0.0], [0.0, 1.0, 0.0]));
    }

    #[test]
    fn long_bar_three_parts_and_sections() {
        let bar = Manifold::cube(Vec3::new(600.0, 40.0, 40.0), false);
        let s = split(&bar, [250.0, 250.0, 250.0], 50, &mut AxisChooser::default(), &mut |_| {}).unwrap();
        assert_eq!(s.parts.len(), 3);
        let v: f64 = s.parts.iter().map(|(_, m)| m.volume()).sum();
        assert!((v - 600.0 * 1600.0).abs() < 1e-6);
        assert!(s.parts.iter().all(|(_, m)| fits(size_of(m), [250.0; 3])));
        // the face section of each cut is the 40 x 40 bar section
        for sec in &s.sections {
            assert!((sec.face.area() - 1600.0).abs() < 1e-6, "{}", sec.face.area());
            assert_eq!(sec.levels.len(), SECTION_LEVELS.len());
        }
        // leaf lookup
        let c0 = &s.cuts[0];
        let p = c0.plane.point(20.0, 20.0, -1.0);
        let leaf = s.leaf_at(0, p);
        assert!(s.parts.iter().any(|(id, _)| *id == leaf));
        assert!(s.descends(leaf, c0.below));
    }
}

#[cfg(test)]
mod proxy_probe {
    /// KAKUDAI_PROXY=model.stl cargo test --release -p kakudai-core proxy_probe -- --nocapture
    #[test]
    fn simplify_speed() {
        let Ok(p) = std::env::var("KAKUDAI_PROXY") else { return };
        let mut m = crate::load::load_stl(&std::fs::read(&p).unwrap());
        let s = 400.0 / m.size().iter().cloned().fold(0.0, f64::max);
        m.scale(s);
        crate::repair::repair(&mut m);
        let man = super::import(&m, false).unwrap().man;
        for tol in [0.25, 0.5, 1.0, 2.0] {
            let t = std::time::Instant::now();
            let p = man.simplify(tol);
            println!("tol {tol}: {} -> {} tris in {:?}, vol {:.4}", man.num_tri(), p.num_tri(), t.elapsed(), p.volume() / man.volume());
        }
    }
}
