//! Connectors at the cut faces: dowel holes for separate pins (default) or
//! built-in frustum plugs, part names engraved on cut faces, and a fit-test
//! coupon. Placement is 2D, in each cut's plane frame:
//!
//! allowed = cut face, shrunk by (hole radius + wall), intersected with the
//!   sections at every level the pin reaches on both sides (shrunk the same),
//!   minus a band around every later cut plane that crosses the face.
//!
//! Per section island the biggest preset that fits is used; 2 to 4 pins by
//! farthest-point sampling (Chopper's coverage radius 20 x pin radius sets the
//! count); pins of different cuts may not come closer than the wall. Fallback:
//! smaller pin, one pin (warned: may rotate), none (warned: glue only).

use crate::cut::{Plane, Split, FACE_EPS};
use crate::mesh::{dot, norm, sub};
use manifold_rust::cross_section::CrossSection;
use manifold_rust::linalg::{Vec2, Vec3};
use manifold_rust::manifold::Manifold;
use manifold_rust::types::{OpType, Polygons};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    /// separate pins in holes on both sides
    Dowel,
    /// frustum peg on the lower (-n) side, hole on the other
    Plug,
    /// lap joint for thin shells: a band along the inside of the wall, fused
    /// to the lower (-n) part, sliding into the other part
    Lip,
    None,
}

/// Cross-section of dowels, plugs and their holes. Square and hex print better on
/// FDM: separate pins lie on a flat instead of standing up (layers across the
/// shear plane are weak), holes keep a vertex pointing to world +Z so a hole
/// running sideways needs no support, and the flats stop parts from turning.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Shape {
    #[default]
    Round,
    Square,
    Hex,
}

impl Shape {
    pub fn sides(self) -> usize {
        match self {
            Shape::Round => 0,
            Shape::Square => 4,
            Shape::Hex => 6,
        }
    }
    /// circumradius / apothem (the size is measured across flats)
    pub fn circ(self) -> f64 {
        match self.sides() {
            0 => 1.0,
            n => 1.0 / (std::f64::consts::PI / n as f64).cos(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ConnSettings {
    pub kind: Kind,
    /// dowel and plug cross-section; the diameter is measured across flats
    pub shape: Shape,
    /// fixed pin diameter; None picks from `presets_mm` per island
    pub diameter_mm: Option<f64>,
    pub presets_mm: Vec<f64>,
    /// radial clearance of the hole
    pub clearance_mm: f64,
    /// hole depth per side = ratio x diameter
    pub depth_ratio: f64,
    /// extra hole depth so the pin never bottoms out
    pub end_gap_mm: f64,
    /// material kept around holes and to the part surface
    pub wall_mm: f64,
    pub max_per_island: usize,
    pub engrave: bool,
    pub engrave_depth_mm: f64,
    pub coupon: bool,
    /// lip joints: band width inward from the wall, and reach on each side of the cut
    pub lip_width_mm: f64,
    pub lip_length_mm: f64,
    /// Joint reinforcement in the Bambu Studio / OrcaSlicer project 3MF: a
    /// modifier volume around each cut (both sides, `joint_zone_mm` each way)
    /// with this sparse infill percent and wall count. None = off.
    pub joint_infill_percent: Option<u32>,
    pub joint_wall_loops: Option<u32>,
    pub joint_zone_mm: f64,
}

impl Default for ConnSettings {
    fn default() -> Self {
        ConnSettings {
            kind: Kind::Dowel,
            shape: Shape::Round,
            diameter_mm: None,
            presets_mm: vec![5.0, 4.0, 3.0, 1.75],
            clearance_mm: 0.2,
            depth_ratio: 1.5,
            end_gap_mm: 0.25,
            wall_mm: 1.2,
            max_per_island: 4,
            engrave: true,
            engrave_depth_mm: 0.6,
            coupon: true,
            lip_width_mm: 4.0,
            lip_length_mm: 8.0,
            joint_infill_percent: None,
            joint_wall_loops: None,
            joint_zone_mm: 15.0,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Connector {
    /// 1-based cut index
    pub cut: usize,
    pub kind: Kind,
    pub shape: Shape,
    /// diameter, or width across flats for square and hex
    pub diameter_mm: f64,
    /// world direction from the centre to one corner of a square or hex profile
    pub vertex_dir: [f64; 3],
    /// pin length (dowel) or peg height (plug)
    pub length_mm: f64,
    /// centre on the cut plane, mm
    pub at: [f64; 3],
    /// node ids of the parts holding the two ends
    pub below: usize,
    pub above: usize,
}

pub struct Lip {
    /// index into cuts
    pub cut: usize,
    /// band, both sides of the cut (fused to the lower part)
    pub solid: Manifold,
    /// clearance cut for the upper part
    pub cutter: Manifold,
}

#[derive(Default)]
pub struct Placement {
    pub connectors: Vec<Connector>,
    pub lips: Vec<Lip>,
    pub warnings: Vec<String>,
}

/// Drop polygon vertices closer than `min` to the last kept one. Offsets leave
/// edges of 0.001 to 0.05 mm, and extruding those gave coincident vertices
/// (pinches) in Manifold's output (Tested).
pub fn no_short_edges(polys: &Polygons, min: f64) -> Polygons {
    polys
        .iter()
        .filter_map(|poly| {
            let mut out: Vec<Vec2> = Vec::with_capacity(poly.len());
            for &p in poly {
                if out.last().is_none_or(|q: &Vec2| (p.x - q.x).hypot(p.y - q.y) >= min) {
                    out.push(p);
                }
            }
            while out.len() > 3 && (out[0].x - out[out.len() - 1].x).hypot(out[0].y - out[out.len() - 1].y) < min {
                out.pop();
            }
            (out.len() >= 3).then_some(out)
        })
        .collect()
}

/// Joint modifier volumes for one part (node `leaf`): per cut it borders, a
/// box around the cut face, `zone` mm each side, trimmed to the part's cell.
pub fn joint_modifiers(sp: &Split, leaf: usize, part: &Manifold, zone: f64) -> Vec<Manifold> {
    let (plo, phi) = crate::cut::bbox(part);
    let mut out = vec![];
    for (ci, c) in sp.cuts.iter().enumerate() {
        let side = if sp.descends(leaf, c.below) {
            c.below
        } else if sp.descends(leaf, c.above) {
            c.above
        } else {
            continue;
        };
        let b = sp.sections[ci].face.bounds();
        if b.max.x < b.min.x {
            continue;
        }
        let m = 5.0;
        let size = Vec3::new(b.max.x - b.min.x + 2.0 * m, b.max.y - b.min.y + 2.0 * m, 2.0 * zone);
        let bx = Manifold::cube(size, false).translate(Vec3::new(b.min.x - m, b.min.y - m, 0.0)).transform(&c.plane.to_world(-zone));
        let piece = sp.clip_to_leaf(&bx, side, leaf, 0.0);
        if piece.is_empty() {
            continue;
        }
        let (lo, hi) = crate::cut::bbox(&piece);
        if (0..3).all(|k| lo[k] <= phi[k] && hi[k] >= plo[k]) && piece.volume() > 1.0 {
            out.push(piece);
        }
    }
    out
}

/// Edges shared by more than two faces once vertices are merged by position
/// (surfaces touching along an edge).
pub fn pinched_edges(m: &Manifold) -> usize {
    crate::cut::from_manifold(m).pinched_edges()
}

/// Lap joints for thin shells (see `Kind::Lip`). Per section island: inside =
/// the island's convex hull minus the wall (works for closed rings and open
/// U-strips); band = wall grown by the lip width, kept inside, then trimmed to
/// what stays inside at every section level the lip reaches in the upper part.
fn place_lips(sp: &Split, s: &ConnSettings) -> Placement {
    let mut out = Placement::default();
    let (w, l, c) = (s.lip_width_mm, s.lip_length_mm.min(crate::cut::SECTION_LEVELS.iter().cloned().fold(0.0, f64::max)), s.clearance_mm);
    for (ci, cut) in sp.cuts.iter().enumerate() {
        let sec = &sp.sections[ci];
        let p = cut.plane;
        for isl in sec.face.decompose() {
            // inside: a closed ring's holes (hollow statues, closed shells); an open
            // strip's convex hull minus the wall. The hull rule on a ring would also
            // take concave pockets outside the model (lips outside, Tested).
            let polys = isl.to_polygons();
            let signed = |p: &Vec<Vec2>| (0..p.len()).map(|i| p[i].x * p[(i + 1) % p.len()].y - p[(i + 1) % p.len()].x * p[i].y).sum::<f64>() / 2.0;
            let holes: Polygons = polys.iter().filter(|p| signed(p) < 0.0).map(|p| p.iter().rev().copied().collect()).collect();
            let inside = if holes.is_empty() {
                CrossSection::hull_cross_sections(std::slice::from_ref(&isl)).difference(&isl)
            } else {
                CrossSection::new(holes)
            };
            let mut band = isl.offset(w).intersection(&inside);
            for (h, lv) in &sec.levels {
                if *h > 0.0 && *h <= l + 1e-9 {
                    band = band.difference(&lv.offset(c));
                }
            }
            // drop slivers
            let band = band.offset(-0.4).offset(0.4);
            if band.is_empty() || band.area() < w * w {
                out.warnings.push(format!("cut {}: no room for a lip on an island of {:.0} mm²; glue only", cut.index, isl.area()));
                continue;
            }
            // below the cut the band also covers the wall, so it fuses into the part;
            // above the cut only the inside band (trimmed above) slides into the other part
            // below the cut: the band grown 0.6 mm, so it overlaps into the wall and fuses
            let mut fused = band.offset(0.6);
            // stay inside the shell's outline at every level the lip reaches
            let mut band = band;
            for (h, lv) in &sec.levels {
                if h.abs() <= l + 1e-9 {
                    // 0.3 mm inside the outline: a lip edge exactly on the shell surface would
                    // touch it along a line (a non-manifold pinch in the STL, Tested)
                    let hl = CrossSection::hull_cross_sections(std::slice::from_ref(lv)).offset(-0.3);
                    if *h < 0.0 {
                        fused = fused.intersection(&hl);
                    } else {
                        band = band.intersection(&hl);
                    }
                }
            }
            if fused.is_empty() || band.is_empty() || band.area() < w * w {
                out.warnings.push(format!("cut {}: the shell turns too sharply here for a lip; glue only", cut.index));
                continue;
            }
            // Contours touching at a point extrude into a pinched solid (two surfaces
            // sharing an edge; non-manifold in STL, Tested on the car shell). Clean the
            // profiles (close, open) and retry with another radius until no pinch is left.
            let mut made = None;
            for r in [0.2, 0.33, 0.47, 0.61] {
                let clean = |c: &CrossSection| c.offset(r).offset(-2.0 * r).offset(r);
                let low = Manifold::extrude(&no_short_edges(&clean(&fused).to_polygons(), 0.1), l + 0.05, 0, 0.0, Vec2::new(1.0, 1.0)).transform(&p.to_world(-l));
                // 0.1 mm smaller so its sides do not coincide with the lower block's
                let high = Manifold::extrude(&no_short_edges(&clean(&band).offset(-0.1).to_polygons(), 0.1), l, 0, 0.0, Vec2::new(1.0, 1.0)).transform(&p.to_world(0.0));
                let solid = low.union(&high);
                if pinched_edges(&solid) == 0 {
                    made = Some(solid);
                    break;
                }
            }
            let Some(solid) = made else {
                out.warnings.push(format!("cut {}: lip geometry not clean on an island of {:.0} mm²; glue only", cut.index, isl.area()));
                continue;
            };

            let cutter = Manifold::extrude(&band.offset(c).to_polygons(), l + c + 0.5, 0, 0.0, Vec2::new(1.0, 1.0)).transform(&p.to_world(-0.5));
            let b = band.bounds();
            let at = p.point((b.min.x + b.max.x) / 2.0, (b.min.y + b.max.y) / 2.0, 0.0);
            let below = sp.leaf_at(cut.below, p.point((b.min.x + b.max.x) / 2.0, (b.min.y + b.max.y) / 2.0, -0.5));
            let above = sp.leaf_at(cut.above, p.point((b.min.x + b.max.x) / 2.0, (b.min.y + b.max.y) / 2.0, 0.5));
            out.connectors.push(Connector { cut: cut.index, kind: Kind::Lip, shape: Shape::Round, diameter_mm: w, vertex_dir: [0.0, 0.0, 1.0], length_mm: 2.0 * l, at, below, above });
            out.lips.push(Lip { cut: ci, solid, cutter });
        }
    }
    out
}

/// Distance between segments p0-p1 and q0-q1.
fn seg_seg(p0: [f64; 3], p1: [f64; 3], q0: [f64; 3], q1: [f64; 3]) -> f64 {
    let d1 = sub(p1, p0);
    let d2 = sub(q1, q0);
    let r = sub(p0, q0);
    let (a, e, f) = (dot(d1, d1), dot(d2, d2), dot(d2, r));
    let (s, t);
    if a <= 1e-12 && e <= 1e-12 {
        return norm(r);
    }
    if a <= 1e-12 {
        s = 0.0;
        t = (f / e).clamp(0.0, 1.0);
    } else {
        let c = dot(d1, r);
        if e <= 1e-12 {
            t = 0.0;
            s = (-c / a).clamp(0.0, 1.0);
        } else {
            let b = dot(d1, d2);
            let den = a * e - b * b;
            let mut ss = if den > 1e-12 { ((b * f - c * e) / den).clamp(0.0, 1.0) } else { 0.0 };
            let mut tt = (b * ss + f) / e;
            if tt < 0.0 {
                tt = 0.0;
                ss = (-c / a).clamp(0.0, 1.0);
            } else if tt > 1.0 {
                tt = 1.0;
                ss = ((b - c) / a).clamp(0.0, 1.0);
            }
            s = ss;
            t = tt;
        }
    }
    let cp = [0, 1, 2].map(|k| p0[k] + d1[k] * s);
    let cq = [0, 1, 2].map(|k| q0[k] + d2[k] * t);
    norm(sub(cp, cq))
}

/// Even-odd point in polygon set (outer contours and holes).
pub fn inside(polys: &Polygons, x: f64, y: f64) -> bool {
    let mut c = false;
    for poly in polys {
        let n = poly.len();
        let mut j = n.wrapping_sub(1);
        for i in 0..n {
            let (a, b) = (poly[i], poly[j]);
            if (a.y > y) != (b.y > y) && x < (b.x - a.x) * (y - a.y) / (b.y - a.y) + a.x {
                c = !c;
            }
            j = i;
        }
    }
    c
}

fn rect(x0: f64, y0: f64, x1: f64, y1: f64) -> CrossSection {
    CrossSection::new(vec![vec![Vec2::new(x0, y0), Vec2::new(x1, y0), Vec2::new(x1, y1), Vec2::new(x0, y1)]])
}

/// Band (in the cut's section frame) where a later cut plane `q` passes within
/// `w` of any point of the slab h in [h0, h1] around plane `p`.
fn band(p: &Plane, q: &Plane, h0: f64, h1: f64, w: f64, big: f64) -> Option<CrossSection> {
    let (u, v) = p.frame();
    let (a, b) = (dot(q.n, u), dot(q.n, v));
    let l = (a * a + b * b).sqrt();
    if l < 1e-6 {
        return None; // parallel: handled as a depth limit
    }
    let cn = dot(q.n, p.n);
    let c = |h: f64| (q.d - (p.d + h) * cn) / l;
    let (o0, o1) = (c(h0).min(c(h1)) - w, c(h0).max(c(h1)) + w);
    let (nx, ny) = (a / l, b / l);
    let (dx, dy) = (-ny, nx);
    let pt = |o: f64, s: f64| Vec2::new(nx * o + dx * s, ny * o + dy * s);
    let poly = vec![pt(o0, -big), pt(o1, -big), pt(o1, big), pt(o0, big)];
    // make it counter-clockwise
    let area: f64 = (0..4).map(|i| poly[i].x * poly[(i + 1) % 4].y - poly[(i + 1) % 4].x * poly[i].y).sum();
    let poly = if area < 0.0 { poly.into_iter().rev().collect() } else { poly };
    Some(CrossSection::new(vec![poly]))
}

struct PinGeo {
    r_hole: f64,
    depth: f64,
    /// hole reach per side (depth + end gap)
    reach: f64,
}

fn geo(d: f64, s: &ConnSettings) -> PinGeo {
    let depth = s.depth_ratio * d;
    PinGeo { r_hole: d / 2.0 + s.clearance_mm, depth, reach: depth + s.end_gap_mm }
}

/// Place connectors on every cut of `sp`.
pub fn place(sp: &Split, s: &ConnSettings) -> Placement {
    let mut out = Placement::default();
    if s.kind == Kind::None {
        return out;
    }
    if s.kind == Kind::Lip {
        return place_lips(sp, s);
    }
    let sizes: Vec<f64> = match s.diameter_mm {
        Some(d) => vec![d],
        None => {
            let mut v = s.presets_mm.clone();
            v.sort_by(|a, b| b.partial_cmp(a).unwrap());
            v
        }
    };
    // placed pins as 3D segments with radius
    let mut placed: Vec<([f64; 3], [f64; 3], f64)> = vec![];
    for (ci, c) in sp.cuts.iter().enumerate() {
        let sec = &sp.sections[ci];
        let p = c.plane;
        let b = sec.face.bounds();
        let big = 10.0 * ((b.max.x - b.min.x).abs() + (b.max.y - b.min.y).abs() + 1.0);
        // later cuts inside either half
        let later: Vec<(Plane, i32)> = sp
            .cuts
            .iter()
            .filter(|c2| c2.index != c.index)
            .filter_map(|c2| {
                if sp.descends(c2.parent, c.below) {
                    Some((c2.plane, -1))
                } else if sp.descends(c2.parent, c.above) {
                    Some((c2.plane, 1))
                } else {
                    None
                }
            })
            .collect();
        // parallel later cuts limit the reach on their side
        let mut reach_lim = [f64::INFINITY; 2]; // below, above
        for (q, side) in &later {
            if dot(q.n, p.n).abs() > 1.0 - 1e-6 {
                let h = (q.d * dot(q.n, p.n).signum() - p.d).abs();
                let k = if *side < 0 { 0 } else { 1 };
                reach_lim[k] = reach_lim[k].min(h - s.wall_mm);
            }
        }
        let islands = sec.face.decompose();
        for isl in islands {
            let ia = isl.area();
            let mut done = false;
            for &d in &sizes {
                let g = geo(d, s);
                // spacing and wall checks use the corner radius
                let rc_hole = g.r_hole * s.shape.circ();
                let reach_plug = if s.kind == Kind::Plug { g.depth + s.end_gap_mm } else { g.reach };
                if reach_plug > reach_lim[0].min(reach_lim[1]) {
                    continue;
                }
                let shrink = rc_hole + s.wall_mm;
                let mut region = isl.offset(-shrink);
                if region.is_empty() {
                    continue;
                }
                for (h, lv) in &sec.levels {
                    if h.abs() <= reach_plug.ceil() {
                        region = region.intersection(&lv.offset(-shrink));
                    }
                }
                let bands: Vec<CrossSection> = later
                    .iter()
                    .filter_map(|(q, side)| {
                        let (h0, h1) = if *side < 0 { (-reach_plug, 0.0) } else { (0.0, reach_plug) };
                        band(&p, q, h0, h1, rc_hole + s.wall_mm, big)
                    })
                    .collect();
                if !bands.is_empty() {
                    region = region.difference(&CrossSection::batch_boolean(&bands, OpType::Add));
                }
                if region.is_empty() || region.area() < 1e-6 {
                    continue;
                }
                // candidates on a grid inside the region
                let rb = region.bounds();
                let polys = region.to_polygons();
                let span = ((rb.max.x - rb.min.x) * (rb.max.y - rb.min.y)).max(1e-9);
                let step = (span / 4000.0).sqrt().max(d / 4.0);
                let mut cand = vec![];
                let mut y = rb.min.y + step / 2.0;
                while y < rb.max.y {
                    let mut x = rb.min.x + step / 2.0;
                    while x < rb.max.x {
                        if inside(&polys, x, y) {
                            cand.push((x, y));
                        }
                        x += step;
                    }
                    y += step;
                }
                if cand.is_empty() {
                    // region thinner than the grid: use its vertices' centroid per contour
                    for poly in &polys {
                        let n = poly.len() as f64;
                        let (sx, sy) = poly.iter().fold((0.0, 0.0), |a, v| (a.0 + v.x / n, a.1 + v.y / n));
                        if inside(&polys, sx, sy) {
                            cand.push((sx, sy));
                        }
                    }
                }
                let seg = |x: f64, y: f64| {
                    let (h0, h1) = if s.kind == Kind::Plug { (-0.5, g.depth) } else { (-g.reach, g.reach) };
                    (p.point(x, y, h0), p.point(x, y, h1))
                };
                let clear = |x: f64, y: f64, placed: &[([f64; 3], [f64; 3], f64)]| {
                    let (a, b2) = seg(x, y);
                    placed.iter().all(|(q0, q1, r)| seg_seg(a, b2, *q0, *q1) >= r + rc_hole + s.wall_mm)
                };
                cand.retain(|&(x, y)| clear(x, y, &placed));
                if cand.is_empty() {
                    continue;
                }
                let rc = 10.0 * d; // Chopper: coverage radius 20 x connector radius
                let want = ((ia / (std::f64::consts::PI * rc * rc)).ceil() as usize).clamp(2, s.max_per_island.max(1));
                let (cx, cy) = cand.iter().fold((0.0, 0.0), |a, c| (a.0 + c.0, a.1 + c.1));
                let (cx, cy) = (cx / cand.len() as f64, cy / cand.len() as f64);
                let first = *cand.iter().max_by(|a, b| ((a.0 - cx).hypot(a.1 - cy)).partial_cmp(&(b.0 - cx).hypot(b.1 - cy)).unwrap()).unwrap();
                let mut chosen = vec![first];
                let min_gap = 2.0 * rc_hole + 2.0 * s.wall_mm;
                while chosen.len() < want {
                    let best = cand.iter().map(|c| (c, chosen.iter().map(|q| (c.0 - q.0).hypot(c.1 - q.1)).fold(f64::INFINITY, f64::min))).max_by(|a, b| a.1.partial_cmp(&b.1).unwrap());
                    match best {
                        Some((c, dist)) if dist >= min_gap => chosen.push(*c),
                        _ => break,
                    }
                }
                if chosen.len() == 1 {
                    out.warnings.push(format!("cut {}: island of {:.0} mm² has room for 1 pin only (Ø{d} mm); parts may turn around it", c.index, ia));
                }
                for (x, y) in chosen {
                    let at = p.point(x, y, 0.0);
                    let below = sp.leaf_at(c.below, p.point(x, y, -FACE_EPS.max(0.5)));
                    let above = sp.leaf_at(c.above, p.point(x, y, 0.5));
                    let (a, b2) = seg(x, y);
                    placed.push((a, b2, rc_hole));
                    let length = if s.kind == Kind::Plug { g.depth } else { 2.0 * g.depth };
                    let phi = vertex_angle(&p, at);
                    let vertex_dir = sub3(p.point(x + phi.cos(), y + phi.sin(), 0.0), at);
                    out.connectors.push(Connector { cut: c.index, kind: s.kind, shape: s.shape, diameter_mm: d, vertex_dir, length_mm: length, at, below, above });
                }
                done = true;
                break;
            }
            if !done {
                out.warnings.push(format!("cut {}: island of {:.0} mm² has no room for a pin; glue only", c.index, ia));
            }
        }
    }
    out
}

const SEGS: i32 = 32;

fn sub3(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

/// In-plane angle (local frame of `p`) of the square or hex corner: towards world
/// +Z, so a hole running sideways has a peak on top and prints without support
/// when the part keeps its orientation. Cuts facing up use the local x axis.
fn vertex_angle(p: &Plane, at: [f64; 3]) -> f64 {
    let a = p.local(at);
    let b = p.local([at[0], at[1], at[2] + 1.0]);
    let (ux, uy) = (b[0] - a[0], b[1] - a[1]);
    if ux.hypot(uy) < 0.1 { 0.0 } else { uy.atan2(ux) }
}

/// Regular polygon with apothem `a` (half the width across flats) and one
/// corner at angle `phi`, centred on the origin.
fn ngon(n: usize, a: f64, phi: f64) -> Polygons {
    let r = a / (std::f64::consts::PI / n as f64).cos();
    vec![(0..n).map(|k| {
        let t = phi + std::f64::consts::TAU * k as f64 / n as f64;
        Vec2::new(r * t.cos(), r * t.sin())
    }).collect()]
}

/// Solid along the plane normal through local (x, y), from height h0 to h1,
/// size r0 at h0 and r1 at h1 (radius, or half the width across flats).
#[allow(clippy::too_many_arguments)]
fn post(p: &Plane, x: f64, y: f64, h0: f64, h1: f64, r0: f64, r1: f64, sh: Shape, phi: f64) -> Manifold {
    let m = match sh.sides() {
        0 => Manifold::cylinder(h1 - h0, r0, r1, SEGS),
        n => Manifold::extrude(&ngon(n, r0, phi), h1 - h0, 0, 0.0, Vec2::new(r1 / r0, r1 / r0)),
    };
    m.translate(Vec3::new(x, y, 0.0)).transform(&p.to_world(h0))
}

/// A separate dowel pin of size `d` and length `len`, lying along +X from the
/// origin on a flat (square, hex) or its side (round), on the bed at z = 0, y >= 0.
fn pin_bar(d: f64, len: f64, sh: Shape) -> Manifold {
    let a = d / 2.0;
    match sh.sides() {
        0 => Manifold::cylinder(len, a, a, SEGS).rotate(0.0, 90.0, 0.0).translate(Vec3::new(0.0, a, a)),
        n => {
            // flats at profile x = +-a turn into the bed and the top after the rotation
            let phi = if n == 4 { 45f64.to_radians() } else { 30f64.to_radians() };
            let m = Manifold::extrude(&ngon(n, a, phi), len, 0, 0.0, Vec2::new(1.0, 1.0)).rotate(0.0, 90.0, 0.0);
            let (lo, _) = crate::cut::bbox(&m);
            m.translate(Vec3::new(-lo[0], -lo[1], -lo[2]))
        }
    }
}

/// Booleans for one part: solids to add, holes to subtract, and the hole
/// volume expected inside the part (to detect a hole breaking through).
#[derive(Default)]
pub struct PartOps {
    pub add: Vec<Manifold>,
    pub sub: Vec<Manifold>,
    pub expect_removed: f64,
}

/// Booleans for every part, by node id.
pub fn geometry(sp: &Split, pl: &Placement, s: &ConnSettings) -> HashMap<usize, PartOps> {
    let mut ops: HashMap<usize, PartOps> = HashMap::new();
    let mut hole = |id: usize, m: Manifold, inside: f64| {
        let o = ops.entry(id).or_default();
        o.expect_removed += m.volume() * inside;
        o.sub.push(m);
    };
    let mut pegs: Vec<(usize, Manifold)> = vec![];
    for c in &pl.connectors {
        let p = sp.cuts[c.cut - 1].plane;
        let l = p.local(c.at);
        let g = geo(c.diameter_mm, s);
        let (sh, phi) = (c.shape, {
            let v = p.local([c.at[0] + c.vertex_dir[0], c.at[1] + c.vertex_dir[1], c.at[2] + c.vertex_dir[2]]);
            (v[1] - l[1]).atan2(v[0] - l[0])
        });
        match c.kind {
            Kind::Dowel => {
                // each side gets its half of the hole, slightly past the plane
                let f = g.reach / (g.reach + 0.5);
                hole(c.below, post(&p, l[0], l[1], -g.reach, 0.5, g.r_hole, g.r_hole, sh, phi), f);
                hole(c.above, post(&p, l[0], l[1], -0.5, g.reach, g.r_hole, g.r_hole, sh, phi), f);
            }
            Kind::Plug => {
                let (r0, r1) = (c.diameter_mm / 2.0, c.diameter_mm / 2.0 * 0.8);
                let k = (r1 - r0) / g.depth;
                pegs.push((c.below, post(&p, l[0], l[1], -0.5, g.depth, r0 - 0.5 * k, r1, sh, phi)));
                let hr = g.depth + s.end_gap_mm;
                hole(c.above, post(&p, l[0], l[1], -0.5, hr, r0 + s.clearance_mm - 0.5 * k, r0 + s.clearance_mm + k * hr, sh, phi), hr / (hr + 0.5));
            }
            Kind::None | Kind::Lip => {}
        }
    }
    for (id, m) in pegs {
        ops.entry(id).or_default().add.push(m);
    }
    for lip in &pl.lips {
        let c = &sp.cuts[lip.cut];
        let (lb, hb) = crate::cut::bbox(&lip.solid);
        for leaf in sp.leaves(c.below) {
            let piece = sp.clip_to_leaf(&lip.solid, c.below, leaf, 0.3);
            if piece.is_empty() || piece.volume() <= 1e-3 {
                continue;
            }
            // keep only pieces that overlap (fuse with) this part; a piece clipped into a
            // part with no wall there would float as a separate body (Tested, hollow bunny)
            let Some((_, part)) = sp.parts.iter().find(|(id, _)| *id == leaf) else { continue };
            // per body: a lip piece can be several separate bands, some of them in no wall
            for body in piece.decompose() {
                if body.intersection(part).volume() > 0.5 {
                    ops.entry(leaf).or_default().add.push(body);
                }
            }
        }
        for leaf in sp.leaves(c.above) {
            // only parts near the lip
            let near = sp.parts.iter().find(|(id, _)| *id == leaf).map(|(_, m)| {
                let (pl, ph) = crate::cut::bbox(m);
                (0..3).all(|k| pl[k] <= hb[k] && ph[k] >= lb[k])
            });
            if near == Some(true) {
                ops.entry(leaf).or_default().sub.push(lip.cutter.clone());
            }
        }
    }
    ops
}

/// Apply adds then subtracts to one part.
pub fn apply(m: &Manifold, add: &[Manifold], subtract: &[Manifold]) -> Manifold {
    let mut r = m.clone();
    if !add.is_empty() {
        r = r.union(&Manifold::batch_boolean(add, OpType::Add));
    }
    if !subtract.is_empty() {
        r = r.difference(&Manifold::batch_boolean(subtract, OpType::Add));
    }
    r
}

/// All dowel pins, lying along X in rows, for one STL.
pub fn pins(pl: &Placement) -> Option<Manifold> {
    let mut list: Vec<(f64, f64)> = pl.connectors.iter().filter(|c| c.kind == Kind::Dowel).map(|c| (c.diameter_mm, c.length_mm)).collect();
    let sh = pl.connectors.iter().find(|c| c.kind == Kind::Dowel).map(|c| c.shape).unwrap_or_default();
    if list.is_empty() {
        return None;
    }
    list.sort_by(|a, b| b.partial_cmp(a).unwrap());
    let per_row = 10;
    let mut parts = vec![];
    let mut y = 0.0;
    for row in list.chunks(per_row) {
        let dmax = row.iter().map(|x| x.0).fold(0.0, f64::max) * sh.circ();
        let mut x = 0.0;
        for &(d, len) in row {
            // along X, resting on the bed (on a flat for square and hex)
            parts.push(pin_bar(d, len, sh).translate(Vec3::new(x, y, 0.0)));
            x += len + 4.0;
        }
        y += dmax + 4.0;
    }
    Some(Manifold::compose(&parts))
}

/// Fit-test coupon for each pin size used: two blocks with a hole (or a plug
/// and a hole) and, for dowels, a pin. Takes minutes to print.
pub fn coupon(pl: &Placement, s: &ConnSettings) -> Option<Manifold> {
    if s.kind == Kind::Lip {
        return None;
    }
    let mut ds: Vec<f64> = pl.connectors.iter().map(|c| c.diameter_mm).collect();
    ds.sort_by(|a, b| a.partial_cmp(b).unwrap());
    ds.dedup();
    if ds.is_empty() {
        return None;
    }
    let mut parts = vec![];
    let mut y = 0.0;
    for d in ds {
        let g = geo(d, s);
        let side = 2.0 * (g.r_hole * s.shape.circ() + s.wall_mm) + 8.0;
        let (sh, phi) = (s.shape, std::f64::consts::FRAC_PI_2);
        let h = g.reach + 3.0;
        let block = Manifold::cube(Vec3::new(side, side, h), false);
        let top = Plane::axis(2, h);
        let c = side / 2.0;
        let (a, b) = match s.kind {
            Kind::Plug => {
                let (r0, r1) = (d / 2.0, d / 2.0 * 0.8);
                let k = (r1 - r0) / g.depth;
                let peg = post(&top, c, c, -0.5, g.depth, r0 - 0.5 * k, r1, sh, phi);
                let hr = g.depth + s.end_gap_mm;
                let hole = post(&top, c, c, -hr, 0.5, r0 + s.clearance_mm + k * hr, r0 + s.clearance_mm - 0.5 * k, sh, phi);
                (block.union(&peg), block.difference(&hole))
            }
            _ => {
                let hole = post(&top, c, c, -g.reach, 0.5, g.r_hole, g.r_hole, sh, phi);
                let b = block.difference(&hole);
                (b.clone(), b)
            }
        };
        parts.push(a.translate(Vec3::new(0.0, y, 0.0)));
        parts.push(b.translate(Vec3::new(side + 4.0, y, 0.0)));
        if s.kind == Kind::Dowel {
            let len = 2.0 * g.depth;
            parts.push(pin_bar(d, len, sh).translate(Vec3::new(2.0 * side + 8.0, y, 0.0)));
        }
        y += side + 6.0;
    }
    Some(Manifold::compose(&parts))
}

/// Text as a 2D shape from the public-domain font8x8 glyphs: pixel size `px`,
/// lower-left at the origin, 7 px advance.
pub fn text_shape(t: &str, px: f64) -> CrossSection {
    use font8x8::UnicodeFonts;
    let mut rects: Polygons = vec![];
    for (k, ch) in t.chars().enumerate() {
        let gl = font8x8::BASIC_FONTS.get(ch).or_else(|| font8x8::BASIC_FONTS.get('?')).unwrap();
        for (row, bits) in gl.iter().enumerate() {
            let y0 = (7 - row) as f64 * px;
            let mut col = 0;
            while col < 8 {
                if bits & (1 << col) != 0 {
                    let start = col;
                    while col < 8 && bits & (1 << col) != 0 {
                        col += 1;
                    }
                    let x0 = (7 * k + start) as f64 * px;
                    let x1 = (7 * k + col) as f64 * px;
                    rects.push(vec![Vec2::new(x0, y0), Vec2::new(x1, y0), Vec2::new(x1, y0 + px), Vec2::new(x0, y0 + px)]);
                } else {
                    col += 1;
                }
            }
        }
    }
    // grow a little so pixels touching only at a corner merge (a pinch there
    // would export as a non-manifold edge)
    CrossSection::new(rects).offset_with_params(px * 0.08, 2, 2.0, 0)
}

/// Engrave each part's name on one of its cut faces, clear of connectors.
/// `names`: node id -> part name. Returns cutters per node and warnings.
pub fn engravings(sp: &Split, pl: &Placement, s: &ConnSettings, names: &HashMap<usize, String>) -> (HashMap<usize, Manifold>, Vec<String>) {
    let mut done: HashMap<usize, Manifold> = HashMap::new();
    if !s.engrave {
        return (done, vec![]);
    }
    let dep = s.engrave_depth_mm;
    // candidate faces: (island area, cut index, island, side)
    let mut faces = vec![];
    for (ci, sec) in sp.sections.iter().enumerate() {
        for isl in sec.face.decompose() {
            faces.push((isl.area(), ci, isl));
        }
    }
    faces.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap());
    for (_, ci, isl) in &faces {
        let c = &sp.cuts[*ci];
        let p = c.plane;
        let keep_out: Vec<CrossSection> = pl
            .connectors
            .iter()
            .filter(|k| k.cut == c.index)
            .map(|k| {
                let l = p.local(k.at);
                let r = k.diameter_mm / 2.0 + s.clearance_mm + s.wall_mm + 1.0;
                CrossSection::circle(r, 24).translate(Vec2::new(l[0], l[1]))
            })
            .collect();
        let mut area = isl.offset(-s.wall_mm - 0.5);
        if !keep_out.is_empty() {
            area = area.difference(&CrossSection::batch_boolean(&keep_out, OpType::Add));
        }
        if area.is_empty() {
            continue;
        }
        let polys = area.to_polygons();
        let ab = area.bounds();
        for side in [-1.0f64, 1.0] {
            let probe_xy = {
                // a point inside the region, to find the part on this side
                let mut found = None;
                let n = 20;
                'g: for i in 0..n {
                    for j in 0..n {
                        let x = ab.min.x + (ab.max.x - ab.min.x) * (i as f64 + 0.5) / n as f64;
                        let y = ab.min.y + (ab.max.y - ab.min.y) * (j as f64 + 0.5) / n as f64;
                        if inside(&polys, x, y) {
                            found = Some((x, y));
                            break 'g;
                        }
                    }
                }
                match found {
                    Some(f) => f,
                    None => continue,
                }
            };
            let start = if side < 0.0 { c.below } else { c.above };
            let leaf = sp.leaf_at(start, p.point(probe_xy.0, probe_xy.1, side * 0.5));
            if done.contains_key(&leaf) {
                continue;
            }
            let Some(name) = names.get(&leaf) else { continue };
            // biggest text size that fits, placed at the grid point closest to the region centre
            let cx = (ab.min.x + ab.max.x) / 2.0;
            let cy = (ab.min.y + ab.max.y) / 2.0;
            'size: for px in [1.2, 1.0, 0.8, 0.6] {
                let txt = text_shape(name, px);
                let tb = txt.bounds();
                let (tw, th) = (tb.max.x - tb.min.x, tb.max.y - tb.min.y);
                let n = 24;
                let mut pts = vec![];
                for i in 0..n {
                    for j in 0..n {
                        let x = ab.min.x + (ab.max.x - ab.min.x) * (i as f64 + 0.5) / n as f64;
                        let y = ab.min.y + (ab.max.y - ab.min.y) * (j as f64 + 0.5) / n as f64;
                        pts.push((x, y));
                    }
                }
                pts.sort_by(|a, b| ((a.0 - cx).hypot(a.1 - cy)).partial_cmp(&(b.0 - cx).hypot(b.1 - cy)).unwrap());
                for (x, y) in pts {
                    let r = rect(x - tw / 2.0 - 0.5, y - th / 2.0 - 0.5, x + tw / 2.0 + 0.5, y + th / 2.0 + 0.5);
                    if r.difference(&area).area() > 1e-6 {
                        continue;
                    }
                    // readable from outside: the -n side's face is seen from +n, so
                    // the text reads in (u, v); the +n side's face is mirrored
                    let mut t2 = txt.translate(Vec2::new(-tw / 2.0 - tb.min.x, -th / 2.0 - tb.min.y));
                    if side > 0.0 {
                        t2 = t2.mirror(Vec2::new(1.0, 0.0));
                    }
                    let t2 = t2.translate(Vec2::new(x, y));
                    let solid = Manifold::extrude(&t2.to_polygons(), dep + 0.5, 0, 0.0, Vec2::new(1.0, 1.0));
                    let h0 = if side < 0.0 { -dep } else { -0.5 };
                    done.insert(leaf, solid.transform(&p.to_world(h0)));
                    break 'size;
                }
            }
        }
    }
    let mut warn = vec![];
    for (id, n) in names {
        if !done.contains_key(id) && !sp.cuts.is_empty() {
            warn.push(format!("{n}: no cut face with room for its engraved name"));
        }
    }
    warn.sort();
    (done, warn)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cut::{self, AxisChooser};

    #[test]
    fn seg_distance() {
        assert!((seg_seg([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.5, 1.0, -1.0], [0.5, 1.0, 1.0]) - 1.0).abs() < 1e-12);
        assert!((seg_seg([0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [3.0, 0.0, 0.0], [4.0, 0.0, 0.0]) - 2.0).abs() < 1e-12);
    }

    #[test]
    fn pins_in_bar_cuts() {
        let bar = Manifold::cube(Vec3::new(600.0, 40.0, 40.0), false);
        let sp = cut::split(&bar, [250.0; 3], 50, &mut AxisChooser::default(), &mut |_| {}).unwrap();
        let s = ConnSettings::default();
        let pl = place(&sp, &s);
        assert!(pl.warnings.is_empty(), "{:?}", pl.warnings);
        // 40x40 section: 5 mm pins, at least 2 per cut
        for c in &sp.cuts {
            let n = pl.connectors.iter().filter(|k| k.cut == c.index).count();
            assert!(n >= 2, "cut {} has {n}", c.index);
        }
        assert!(pl.connectors.iter().all(|k| k.diameter_mm == 5.0));
        let ops = geometry(&sp, &pl, &s);
        let mut removed = 0.0;
        for (id, m) in &sp.parts {
            if let Some(a) = ops.get(id) {
                let r = apply(m, &a.add, &a.sub);
                assert_eq!(r.decompose().len(), 1);
                removed += m.volume() - r.volume();
            }
        }
        // hole volume: pi r^2 x reach x 2 sides per pin (polygonal, so a bit less)
        let g = geo(5.0, &s);
        let expect = pl.connectors.len() as f64 * std::f64::consts::PI * g.r_hole * g.r_hole * 2.0 * g.reach;
        assert!((removed / expect - 1.0).abs() < 0.02, "{removed} vs {expect}");
        assert!(pins(&pl).is_some() && coupon(&pl, &s).is_some());
    }

    #[test]
    fn hex_and_square_holes() {
        // the bar is cut across X (vertical cut planes): corners point to world +Z
        let bar = Manifold::cube(Vec3::new(600.0, 40.0, 40.0), false);
        let sp = cut::split(&bar, [250.0; 3], 50, &mut AxisChooser::default(), &mut |_| {}).unwrap();
        for (shape, n) in [(Shape::Hex, 6.0), (Shape::Square, 4.0)] {
            let s = ConnSettings { shape, ..Default::default() };
            let pl = place(&sp, &s);
            assert!(pl.warnings.is_empty(), "{:?}", pl.warnings);
            assert!(pl.connectors.iter().all(|k| k.shape == shape && k.vertex_dir[2] > 0.999), "{:?}", pl.connectors);
            let ops = geometry(&sp, &pl, &s);
            let mut removed = 0.0;
            for (id, m) in &sp.parts {
                let a = &ops[id];
                let r = apply(m, &a.add, &a.sub);
                assert_eq!(r.decompose().len(), 1);
                removed += m.volume() - r.volume();
            }
            // regular n-gon with apothem a: area n a^2 tan(pi/n)
            let g = geo(5.0, &s);
            let area = n * g.r_hole * g.r_hole * (std::f64::consts::PI / n).tan();
            let expect = pl.connectors.len() as f64 * area * 2.0 * g.reach;
            assert!((removed / expect - 1.0).abs() < 0.01, "{shape:?}: {removed} vs {expect}");
            // separate pins lie on a flat: height = size across flats
            let (lo, hi) = crate::cut::bbox(&pins(&pl).unwrap());
            assert!(lo[2].abs() < 1e-6 && (hi[2] - 5.0).abs() < 1e-6, "{shape:?} {lo:?} {hi:?}");
        }
    }

    #[test]
    fn thin_section_falls_back() {
        // 6 mm square rod: 5 and 4 mm pins leave no wall; 3 mm fits once
        let rod = Manifold::cube(Vec3::new(6.0, 6.0, 400.0), false);
        let sp = cut::split(&rod, [250.0; 3], 50, &mut AxisChooser::default(), &mut |_| {}).unwrap();
        let pl = place(&sp, &ConnSettings::default());
        assert!(!pl.connectors.is_empty());
        assert!(pl.connectors.iter().all(|k| k.diameter_mm == 3.0), "{:?}", pl.connectors);
        assert!(pl.warnings.iter().any(|w| w.contains("1 pin only")), "{:?}", pl.warnings);
    }

    #[test]
    fn engraves_names() {
        let bar = Manifold::cube(Vec3::new(400.0, 60.0, 60.0), false);
        let sp = cut::split(&bar, [250.0; 3], 50, &mut AxisChooser::default(), &mut |_| {}).unwrap();
        let s = ConnSettings::default();
        let pl = place(&sp, &s);
        let names: HashMap<usize, String> = sp.parts.iter().enumerate().map(|(i, (id, _))| (*id, format!("P{:02}", i + 1))).collect();
        let (e, w) = engravings(&sp, &pl, &s, &names);
        assert!(w.is_empty(), "{w:?}");
        assert_eq!(e.len(), 2);
        for (id, m) in &sp.parts {
            let r = m.difference(&e[id]);
            assert!(r.volume() < m.volume() - 1.0);
        }
    }

    #[test]
    fn lips_on_thin_shell() {
        let shell = crate::example::car_shell(2.0);
        let sp = cut::split(&shell, [216.0, 216.0, 240.0], 50, &mut AxisChooser::default(), &mut |_| {}).unwrap();
        let s = ConnSettings { kind: Kind::Lip, engrave: false, ..Default::default() };
        let pl = place(&sp, &s);
        assert!(!pl.lips.is_empty(), "{:?}", pl.warnings);
        let ops = geometry(&sp, &pl, &s);
        let mut added = 0.0;
        for (id, m) in &sp.parts {
            if let Some(o) = ops.get(id) {
                let r = apply(m, &o.add, &o.sub);
                assert_eq!(crate::cut::from_manifold(&r).pinched_edges(), 0, "part {id}");
                added += r.volume() - m.volume();
            }
        }
        assert!(added > 0.0, "lips should add material overall");
    }
}
