//! Orientation helpers for splitting 3D models into printable parts. Plain
//! arrays in and out, no dependencies, so other tools (revit2print) can use it.
//!
//! - [`normals`]: candidate cut directions (Chopper: thrice-subdivided octahedron, 129).
//! - [`min_obb`]: minimum-volume oriented bounding box (search over directions,
//!   rotating calipers on the 2D hull, local refinement).
//! - [`dominant_z_rotation`]: plan rotation of a building-like model (wall normals),
//!   with the footprint's minimum-area rectangle as fallback.
//! - [`tiles`] / [`fits`]: print volumes needed for a box, fit test in any axis order.

pub type V3 = [f64; 3];

#[inline]
fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
#[inline]
fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
#[inline]
fn norm(a: V3) -> f64 {
    dot(a, a).sqrt()
}
#[inline]
fn unit(a: V3) -> V3 {
    let l = norm(a).max(1e-300);
    a.map(|x| x / l)
}

/// Unit normals, one per opposite pair (first non-zero component positive),
/// from an octahedron subdivided `n` times per edge. n = 8 gives 129.
pub fn normals(n: usize) -> Vec<V3> {
    let n = n.max(1);
    let mut out: Vec<V3> = vec![];
    for sx in [1.0, -1.0] {
        for sy in [1.0, -1.0] {
            for sz in [1.0, -1.0] {
                for i in 0..=n {
                    for j in 0..=n - i {
                        let k = n - i - j;
                        let p = unit([i as f64 * sx, j as f64 * sy, k as f64 * sz]);
                        let f = p.iter().find(|x| x.abs() > 1e-12).copied().unwrap_or(1.0);
                        let p = if f < 0.0 { p.map(|x| -x) } else { p };
                        if !out.iter().any(|q| (0..3).all(|t| (q[t] - p[t]).abs() < 1e-9)) {
                            out.push(p);
                        }
                    }
                }
            }
        }
    }
    out
}

/// Eigenvectors of a symmetric 3x3 matrix (Jacobi), largest eigenvalue first.
pub fn eigen3(mut a: [[f64; 3]; 3]) -> [V3; 3] {
    let mut v = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
    for _ in 0..60 {
        let (mut p, mut q, mut big) = (0, 1, 0.0);
        for i in 0..3 {
            for j in i + 1..3 {
                if a[i][j].abs() > big {
                    big = a[i][j].abs();
                    p = i;
                    q = j;
                }
            }
        }
        if big < 1e-15 {
            break;
        }
        let th = 0.5 * (2.0 * a[p][q]).atan2(a[q][q] - a[p][p]);
        let (c, s) = (th.cos(), th.sin());
        for k in 0..3 {
            let (akp, akq) = (a[k][p], a[k][q]);
            a[k][p] = c * akp - s * akq;
            a[k][q] = s * akp + c * akq;
        }
        for k in 0..3 {
            let (apk, aqk) = (a[p][k], a[q][k]);
            a[p][k] = c * apk - s * aqk;
            a[q][k] = s * apk + c * aqk;
        }
        for row in v.iter_mut() {
            let (vp, vq) = (row[p], row[q]);
            row[p] = c * vp - s * vq;
            row[q] = s * vp + c * vq;
        }
    }
    let mut idx = [0, 1, 2];
    idx.sort_by(|&i, &j| a[j][j].partial_cmp(&a[i][i]).unwrap());
    idx.map(|i| [v[0][i], v[1][i], v[2][i]])
}

/// Principal axes of a point set, largest spread first.
pub fn pca(pts: &[V3]) -> [V3; 3] {
    let n = pts.len().max(1) as f64;
    let c = pts.iter().fold([0.0; 3], |a, p| [a[0] + p[0] / n, a[1] + p[1] / n, a[2] + p[2] / n]);
    let mut m = [[0.0; 3]; 3];
    for p in pts {
        let d = [p[0] - c[0], p[1] - c[1], p[2] - c[2]];
        for i in 0..3 {
            for j in 0..3 {
                m[i][j] += d[i] * d[j];
            }
        }
    }
    eigen3(m)
}

/// Convex hull (counter-clockwise, no collinear points), Andrew's monotone chain.
pub fn hull_2d(pts: &[[f64; 2]]) -> Vec<[f64; 2]> {
    let mut p: Vec<[f64; 2]> = pts.to_vec();
    p.sort_by(|a, b| a.partial_cmp(b).unwrap());
    p.dedup();
    if p.len() < 3 {
        return p;
    }
    let cr = |o: [f64; 2], a: [f64; 2], b: [f64; 2]| (a[0] - o[0]) * (b[1] - o[1]) - (a[1] - o[1]) * (b[0] - o[0]);
    let mut h: Vec<[f64; 2]> = Vec::with_capacity(2 * p.len());
    for &q in &p {
        while h.len() >= 2 && cr(h[h.len() - 2], h[h.len() - 1], q) <= 0.0 {
            h.pop();
        }
        h.push(q);
    }
    let lower = h.len() + 1;
    for &q in p.iter().rev().skip(1) {
        while h.len() >= lower && cr(h[h.len() - 2], h[h.len() - 1], q) <= 0.0 {
            h.pop();
        }
        h.push(q);
    }
    h.pop();
    h
}

/// Minimum-area rectangle around 2D points.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect2 {
    /// direction of the rectangle's first side, radians in [0, pi/2)
    pub angle: f64,
    /// side lengths along `angle` and perpendicular to it
    pub size: [f64; 2],
    pub center: [f64; 2],
}

/// Rotating calipers over the hull edges.
pub fn min_area_rect(pts: &[[f64; 2]]) -> Rect2 {
    let h = hull_2d(pts);
    if h.len() < 3 {
        let (mut lo, mut hi) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
        for p in &h {
            for k in 0..2 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
        if h.is_empty() {
            return Rect2 { angle: 0.0, size: [0.0; 2], center: [0.0; 2] };
        }
        return Rect2 { angle: 0.0, size: [hi[0] - lo[0], hi[1] - lo[1]], center: [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0] };
    }
    let mut best = (f64::INFINITY, Rect2 { angle: 0.0, size: [0.0; 2], center: [0.0; 2] });
    for i in 0..h.len() {
        let (a, b) = (h[i], h[(i + 1) % h.len()]);
        let ang = (b[1] - a[1]).atan2(b[0] - a[0]).rem_euclid(std::f64::consts::FRAC_PI_2);
        let (c, s) = (ang.cos(), ang.sin());
        let (mut lo, mut hi) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
        for p in &h {
            let q = [p[0] * c + p[1] * s, -p[0] * s + p[1] * c];
            for k in 0..2 {
                lo[k] = lo[k].min(q[k]);
                hi[k] = hi[k].max(q[k]);
            }
        }
        let area = (hi[0] - lo[0]) * (hi[1] - lo[1]);
        if area < best.0 {
            let (mx, my) = ((lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0);
            best = (area, Rect2 { angle: ang, size: [hi[0] - lo[0], hi[1] - lo[1]], center: [mx * c - my * s, mx * s + my * c] });
        }
    }
    best.1
}

/// Oriented box: `axes` are orthonormal rows (right-handed), `size` the
/// extents along them, `center` in world coordinates.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Obb {
    pub axes: [V3; 3],
    pub size: V3,
    pub center: V3,
}

impl Obb {
    pub fn volume(&self) -> f64 {
        self.size[0] * self.size[1] * self.size[2]
    }
}

/// Box with one axis along `n`: min-area rectangle of the projection.
fn box_along(pts: &[V3], n: V3) -> Obb {
    let n = unit(n);
    let r = if n[0].abs() < 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
    let u = unit(cross(n, r));
    let v = cross(n, u);
    let p2: Vec<[f64; 2]> = pts.iter().map(|p| [dot(*p, u), dot(*p, v)]).collect();
    let rc = min_area_rect(&p2);
    let (c, s) = (rc.angle.cos(), rc.angle.sin());
    let a0 = [0, 1, 2].map(|k| u[k] * c + v[k] * s);
    let a1 = [0, 1, 2].map(|k| -u[k] * s + v[k] * c);
    let (lo, hi) = pts.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |a, p| (a.0.min(dot(*p, n)), a.1.max(dot(*p, n))));
    let mid = (lo + hi) / 2.0;
    let center = [0, 1, 2].map(|k| u[k] * rc.center[0] + v[k] * rc.center[1] + n[k] * mid);
    Obb { axes: [a0, a1, cross(a0, a1)], size: [rc.size[0], rc.size[1], hi - lo], center }
}

/// Approximate minimum-volume oriented bounding box. Tries every direction of
/// `normals(8)`, the principal axes and X, Y, Z as one box axis (the other
/// two from the minimum-area rectangle of the projection), then refines the
/// best direction locally. Exact when the optimal box has a face parallel to a
/// tried direction's plane. For big meshes pass a subsample or hull vertices.
pub fn min_obb(pts: &[V3]) -> Obb {
    min_obb_with(pts, 8)
}

/// [`min_obb`] with the octahedron subdivision used for the start directions
/// (8: 129 directions; 4: 33, faster, still refined locally).
pub fn min_obb_with(pts: &[V3], subdivisions: usize) -> Obb {
    if pts.is_empty() {
        return Obb { axes: [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]], size: [0.0; 3], center: [0.0; 3] };
    }
    let mut dirs = normals(subdivisions);
    dirs.extend(pca(pts));
    dirs.extend([[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]);
    let mut best = box_along(pts, dirs[0]);
    let mut best_n = dirs[0];
    for d in dirs {
        let b = box_along(pts, d);
        if b.volume() < best.volume() - 1e-12 {
            best = b;
            best_n = d;
        }
    }
    // local refinement: tilt the box axis in two directions, shrinking steps
    let mut step = 6f64.to_radians();
    while step > 0.05f64.to_radians() {
        let mut improved = false;
        let r = if best_n[0].abs() < 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
        let t1 = unit(cross(best_n, r));
        let t2 = cross(best_n, t1);
        for (a, b) in [(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)] {
            let d = unit([0, 1, 2].map(|k| best_n[k] + step * (a * t1[k] + b * t2[k])));
            let bx = box_along(pts, d);
            if bx.volume() < best.volume() - 1e-12 {
                best = bx;
                best_n = d;
                improved = true;
            }
        }
        if !improved {
            step /= 2.0;
        }
    }
    best
}

/// Print volumes (bed boxes) needed to tile a box of extents `e`, axes matched
/// largest to largest.
pub fn tiles(e: V3, bed: V3) -> f64 {
    let mut s = e;
    let mut b = bed;
    s.sort_by(|a, c| c.partial_cmp(a).unwrap());
    b.sort_by(|a, c| c.partial_cmp(a).unwrap());
    (0..3).map(|k| (s[k] / b[k] - 1e-9).ceil().max(1.0)).product()
}

/// Box of extents `e` fits the bed in some axis order.
pub fn fits(e: V3, bed: V3) -> bool {
    tiles(e, bed) <= 1.0
}

/// Plan rotation of a model about Z.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlanRotation {
    /// direction of the model's main walls (or footprint rectangle side),
    /// degrees in [-45, 45). Rotate the model by `-angle_deg` about Z to align
    /// it with X and Y.
    pub angle_deg: f64,
    /// 0 to 1: share of the evidence that agrees with the angle (wall area
    /// within 2 degrees, or footprint hull area / rectangle area)
    pub confidence: f64,
    pub method: Method,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    /// histogram of near-vertical face normals, modulo 90 degrees
    Walls,
    /// minimum-area rectangle of the XY convex hull
    Footprint,
}

/// Dominant plan rotation of a triangle mesh (Z up). Uses near-vertical faces
/// (|normal z| < 0.3) weighted by area: their normal directions modulo 90
/// degrees, histogram of 0.5 degree bins smoothed over +-2 degrees. When less
/// than `min_wall_share` of the wall area agrees (organic shapes), falls back
/// to the footprint's minimum-area rectangle.
pub fn dominant_z_rotation(v: &[[f32; 3]], t: &[[u32; 3]], min_wall_share: f64) -> PlanRotation {
    const BINS: usize = 180; // 0.5 degree over 90
    let mut h = [0f64; BINS];
    let mut total = 0.0;
    let mut faces: Vec<(f64, f64)> = vec![]; // (angle mod 90, weight)
    for f in t {
        let [a, b, c] = f.map(|i| v[i as usize].map(|x| x as f64));
        let n = cross([b[0] - a[0], b[1] - a[1], b[2] - a[2]], [c[0] - a[0], c[1] - a[1], c[2] - a[2]]);
        let l = norm(n);
        if l <= 0.0 {
            continue;
        }
        let nz = n[2] / l;
        if nz.abs() >= 0.3 {
            continue;
        }
        let w = l / 2.0 * (1.0 - nz.abs());
        let ang = n[1].atan2(n[0]).to_degrees().rem_euclid(90.0);
        h[((ang * 2.0) as usize).min(BINS - 1)] += w;
        faces.push((ang, w));
        total += w;
    }
    if total > 0.0 {
        let sm: Vec<f64> = (0..BINS).map(|i| (-4i64..=4).map(|d| h[(i as i64 + d).rem_euclid(BINS as i64) as usize]).sum()).collect();
        let (bi, &peak) = sm.iter().enumerate().max_by(|a, b| a.1.partial_cmp(b.1).unwrap()).unwrap();
        // area-weighted circular mean (period 90) of the face angles within 2 degrees of the peak
        let pc = (bi as f64 + 0.5) / 2.0;
        let (mut sx, mut sy) = (0.0, 0.0);
        for &(a, w) in &faces {
            let dd = (a - pc + 45.0).rem_euclid(90.0) - 45.0;
            if dd.abs() <= 2.0 {
                let r = (a * 4.0).to_radians();
                sx += w * r.cos();
                sy += w * r.sin();
            }
        }
        let ang = (sy.atan2(sx).to_degrees() / 4.0).rem_euclid(90.0);
        let ang = if ang >= 45.0 { ang - 90.0 } else { ang };
        let share = peak / total;
        if share >= min_wall_share {
            return PlanRotation { angle_deg: ang, confidence: share, method: Method::Walls };
        }
    }
    let p2: Vec<[f64; 2]> = v.iter().map(|p| [p[0] as f64, p[1] as f64]).collect();
    let r = min_area_rect(&p2);
    let hull = hull_2d(&p2);
    let ha: f64 = (0..hull.len()).map(|i| {
        let (a, b) = (hull[i], hull[(i + 1) % hull.len()]);
        a[0] * b[1] - b[0] * a[1]
    }).sum::<f64>() / 2.0;
    let ra = r.size[0] * r.size[1];
    let ang = r.angle.to_degrees();
    let ang = if ang >= 45.0 { ang - 90.0 } else { ang };
    PlanRotation { angle_deg: ang, confidence: if ra > 0.0 { (ha / ra).clamp(0.0, 1.0) } else { 0.0 }, method: Method::Footprint }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rot_z(p: V3, deg: f64) -> V3 {
        let (s, c) = deg.to_radians().sin_cos();
        [p[0] * c - p[1] * s, p[0] * s + p[1] * c, p[2]]
    }

    /// Box mesh (12 triangles), outward.
    fn box_mesh(sx: f64, sy: f64, sz: f64, deg: f64) -> (Vec<[f32; 3]>, Vec<[u32; 3]>) {
        let v: Vec<[f32; 3]> = (0..8).map(|i| {
            let p = [(i & 1) as f64 * sx, ((i >> 1) & 1) as f64 * sy, ((i >> 2) & 1) as f64 * sz];
            rot_z(p, deg).map(|x| x as f32)
        }).collect();
        let t = vec![[0, 2, 1], [1, 2, 3], [4, 5, 6], [5, 7, 6], [0, 1, 4], [1, 5, 4], [2, 6, 3], [3, 6, 7], [0, 4, 2], [2, 4, 6], [1, 3, 5], [3, 7, 5]];
        (v, t)
    }

    #[test]
    fn count_normals() {
        assert_eq!(normals(8).len(), 129);
        assert_eq!(normals(1).len(), 3);
    }

    #[test]
    fn rect_of_rotated_square() {
        let pts: Vec<[f64; 2]> = [[0.0, 0.0], [4.0, 0.0], [4.0, 2.0], [0.0, 2.0]].iter().map(|p| {
            let q = rot_z([p[0], p[1], 0.0], 30.0);
            [q[0], q[1]]
        }).collect();
        let r = min_area_rect(&pts);
        assert!((r.size[0] * r.size[1] - 8.0).abs() < 1e-9);
        assert!((r.angle.to_degrees() - 30.0).abs() < 1e-6 || (r.angle.to_degrees() - 120.0).abs() < 1e-6, "{}", r.angle.to_degrees());
    }

    #[test]
    fn obb_of_tilted_box() {
        // 100 x 40 x 10 box rotated 30 deg about Z then 20 deg about X
        let (v, _) = box_mesh(100.0, 40.0, 10.0, 30.0);
        let pts: Vec<V3> = v.iter().map(|p| {
            let (s, c) = 20f64.to_radians().sin_cos();
            let p = p.map(|x| x as f64);
            [p[0], p[1] * c - p[2] * s, p[1] * s + p[2] * c]
        }).collect();
        let b = min_obb(&pts);
        assert!((b.volume() - 40000.0).abs() < 40.0, "{:?}", b);
        let mut s = b.size;
        s.sort_by(|a, b| b.partial_cmp(a).unwrap());
        assert!((s[0] - 100.0).abs() < 0.5 && (s[1] - 40.0).abs() < 0.5 && (s[2] - 10.0).abs() < 0.5, "{s:?}");
    }

    #[test]
    fn building_rotation() {
        for deg in [0.0, 12.5, 30.0, -20.0, 44.0] {
            let (v, t) = box_mesh(30.0, 12.0, 9.0, deg);
            let r = dominant_z_rotation(&v, &t, 0.3);
            assert_eq!(r.method, Method::Walls);
            let e = (r.angle_deg - deg).rem_euclid(90.0);
            assert!(e < 0.01 || e > 89.99, "{deg}: {r:?}");
        }
    }

    #[test]
    fn tile_counts() {
        assert_eq!(tiles([300.0, 100.0, 50.0], [256.0, 256.0, 256.0]), 2.0);
        assert!(fits([250.0, 100.0, 50.0], [100.0, 256.0, 60.0]));
    }
}
