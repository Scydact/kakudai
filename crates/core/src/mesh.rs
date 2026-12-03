//! Indexed triangle mesh (f32, mm after scaling) and small vector helpers.

use std::collections::HashMap;

pub type V3 = [f32; 3];

#[derive(Clone, Debug, Default)]
pub struct Mesh {
    pub v: Vec<V3>,
    pub t: Vec<[u32; 3]>,
}

#[inline]
pub fn sub(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}
#[inline]
pub fn cross(a: [f64; 3], b: [f64; 3]) -> [f64; 3] {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}
#[inline]
pub fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}
#[inline]
pub fn norm(a: [f64; 3]) -> f64 {
    dot(a, a).sqrt()
}
#[inline]
pub fn d(p: V3) -> [f64; 3] {
    [p[0] as f64, p[1] as f64, p[2] as f64]
}

/// Collects triangles (9 floats) into an indexed mesh, welding vertices with
/// exactly equal coordinates (-0.0 counts as 0.0).
#[derive(Default)]
pub struct Welder {
    map: HashMap<[u32; 3], u32>,
    pub mesh: Mesh,
}

impl Welder {
    pub fn vertex(&mut self, p: V3) -> u32 {
        let p = p.map(|x| if x == 0.0 { 0.0 } else { x });
        let key = p.map(f32::to_bits);
        let v = &mut self.mesh.v;
        *self.map.entry(key).or_insert_with(|| {
            v.push(p);
            (v.len() - 1) as u32
        })
    }
    pub fn tri(&mut self, t: &[f32; 9]) {
        let ids = [0, 1, 2].map(|k| self.vertex([t[3 * k], t[3 * k + 1], t[3 * k + 2]]));
        self.mesh.t.push(ids);
    }
    pub fn finish(self) -> Mesh {
        self.mesh
    }
}

impl Mesh {
    pub fn bounds(&self) -> ([f64; 3], [f64; 3]) {
        let mut lo = [f64::INFINITY; 3];
        let mut hi = [f64::NEG_INFINITY; 3];
        for t in &self.t {
            for &i in t {
                let p = self.v[i as usize];
                for k in 0..3 {
                    lo[k] = lo[k].min(p[k] as f64);
                    hi[k] = hi[k].max(p[k] as f64);
                }
            }
        }
        (lo, hi)
    }

    pub fn size(&self) -> [f64; 3] {
        let (lo, hi) = self.bounds();
        [0, 1, 2].map(|k| (hi[k] - lo[k]).max(0.0))
    }

    /// Scale by `s` about the origin.
    pub fn scale(&mut self, s: f64) {
        for p in &mut self.v {
            for x in p.iter_mut() {
                *x = (*x as f64 * s) as f32;
            }
        }
    }

    /// Turn the model so `up` (z, y, x, -z, -y, -x) points along +Z.
    pub fn set_up(&mut self, up: &str) -> Result<(), String> {
        let f: fn([f32; 3]) -> [f32; 3] = match up.to_ascii_lowercase().as_str() {
            "" | "z" | "+z" => return Ok(()),
            "y" | "+y" => |p| [p[0], -p[2], p[1]],
            "x" | "+x" => |p| [-p[2], p[1], p[0]],
            "-z" => |p| [p[0], -p[1], -p[2]],
            "-y" => |p| [p[0], p[2], -p[1]],
            "-x" => |p| [p[2], p[1], -p[0]],
            _ => return Err(format!("unknown up axis '{up}' (z, y, x, -z, -y, -x)")),
        };
        for p in &mut self.v {
            *p = f(*p);
        }
        Ok(())
    }

    /// Move so the bounding box min corner is at the origin.
    pub fn to_origin(&mut self) {
        let (lo, _) = self.bounds();
        for p in &mut self.v {
            for k in 0..3 {
                p[k] = (p[k] as f64 - lo[k]) as f32;
            }
        }
    }

    /// Weld vertices with equal f32 positions and drop triangles that
    /// collapsed (vertices closer than f32 can tell apart, e.g. Manifold
    /// output rounded from f64). Returns triangles dropped.
    pub fn weld_clean(&mut self) -> usize {
        let mut w = Welder::default();
        let remap: Vec<u32> = self.v.iter().map(|&p| w.vertex(p)).collect();
        let n0 = self.t.len();
        let t: Vec<[u32; 3]> = self.t.iter().map(|f| f.map(|i| remap[i as usize])).filter(|f| f[0] != f[1] && f[1] != f[2] && f[2] != f[0]).collect();
        // faces that became the same triangle: a back-to-back pair is a zero-thickness
        // sheet (drop both); an identical copy is dropped once
        let canon = |f: &[u32; 3]| {
            let k = (0..3).min_by_key(|&i| f[i]).unwrap();
            let r = [f[k], f[(k + 1) % 3], f[(k + 2) % 3]];
            let mut srt = r;
            srt.sort_unstable();
            (srt, r[1] < r[2]) // (vertex set, orientation)
        };
        let mut seen: HashMap<([u32; 3], bool), usize> = HashMap::new();
        for f in &t {
            *seen.entry(canon(f)).or_default() += 1;
        }
        let mut emitted: HashMap<([u32; 3], bool), usize> = HashMap::new();
        let t: Vec<[u32; 3]> = t
            .into_iter()
            .filter(|f| {
                let (set, o) = canon(f);
                let same = seen[&(set, o)];
                let opp = seen.get(&(set, !o)).copied().unwrap_or(0);
                // keep (same - opp) copies, at most one
                let keep = same.saturating_sub(opp).min(1);
                let e = emitted.entry((set, o)).or_default();
                *e += 1;
                *e <= keep
            })
            .collect();
        self.v = w.finish().v;
        self.t = t;
        n0 - self.t.len()
    }

    /// Solid bodies: closed surface pieces with positive volume (voids inside a
    /// body have negative volume and are not counted).
    pub fn bodies(&self) -> usize {
        self.piece_volumes().iter().filter(|v| **v > 0.0).count()
    }

    fn piece_volumes(&self) -> Vec<f64> {
        let mut parent: Vec<usize> = (0..self.v.len()).collect();
        fn find(p: &mut [usize], mut x: usize) -> usize {
            while p[x] != x {
                p[x] = p[p[x]];
                x = p[x];
            }
            x
        }
        for t in &self.t {
            let a = find(&mut parent, t[0] as usize);
            for &j in &t[1..] {
                let b = find(&mut parent, j as usize);
                if a != b {
                    parent[b] = a;
                }
            }
        }
        let mut vol: HashMap<usize, f64> = HashMap::new();
        for t in &self.t {
            let [a, b, c] = t.map(|i| d(self.v[i as usize]));
            *vol.entry(find(&mut parent, t[0] as usize)).or_default() += dot(a, cross(b, c)) / 6.0;
        }
        vol.into_values().collect()
    }

    /// Remove closed surface pieces with |volume| under `min` mm3: slivers left
    /// by booleans, and tiny closed voids (filled). Returns how many were removed.
    pub fn drop_tiny_pieces(&mut self, min: f64) -> usize {
        let n = self.v.len();
        let mut parent: Vec<usize> = (0..n).collect();
        fn find(p: &mut [usize], mut x: usize) -> usize {
            while p[x] != x {
                p[x] = p[p[x]];
                x = p[x];
            }
            x
        }
        for t in &self.t {
            let a = find(&mut parent, t[0] as usize);
            for &j in &t[1..] {
                let b = find(&mut parent, j as usize);
                if a != b {
                    parent[b] = a;
                }
            }
        }
        let mut vol: HashMap<usize, f64> = HashMap::new();
        for t in &self.t {
            let [a, b, c] = t.map(|i| d(self.v[i as usize]));
            *vol.entry(find(&mut parent, t[0] as usize)).or_default() += dot(a, cross(b, c)) / 6.0;
        }
        let tiny: std::collections::HashSet<usize> = vol.iter().filter(|(_, v)| v.abs() < min).map(|(k, _)| *k).collect();
        if tiny.is_empty() || tiny.len() == vol.len() {
            return 0;
        }
        self.t.retain(|t| !tiny.contains(&find(&mut parent, t[0] as usize)));
        tiny.len()
    }

    /// Edges used by more than two faces (after merging vertices by position).
    pub fn pinched_edges(&self) -> usize {
        let mut c: HashMap<(u32, u32), u32> = HashMap::with_capacity(self.t.len() * 3 / 2);
        for f in &self.t {
            for k in 0..3 {
                let (a, b) = (f[k], f[(k + 1) % 3]);
                *c.entry(if a < b { (a, b) } else { (b, a) }).or_default() += 1;
            }
        }
        c.values().filter(|&&n| n > 2).count()
    }

    /// Signed volume (positive for a closed outward-facing surface).
    pub fn volume(&self) -> f64 {
        self.t.iter().map(|t| {
            let [a, b, c] = t.map(|i| d(self.v[i as usize]));
            dot(a, cross(b, c)) / 6.0
        }).sum()
    }

    pub fn area(&self) -> f64 {
        self.t.iter().map(|t| tri_area(self, t)).sum()
    }

    /// Binary STL.
    pub fn to_stl(&self, header: &str) -> Vec<u8> {
        let mut out = Vec::with_capacity(84 + 50 * self.t.len());
        let mut hdr = [0u8; 80];
        let h = header.as_bytes();
        hdr[..h.len().min(80)].copy_from_slice(&h[..h.len().min(80)]);
        out.extend_from_slice(&hdr);
        out.extend_from_slice(&(self.t.len() as u32).to_le_bytes());
        for t in &self.t {
            let [a, b, c] = t.map(|i| self.v[i as usize]);
            let n = cross(sub(d(b), d(a)), sub(d(c), d(a)));
            let l = norm(n).max(1e-30);
            for v in [n.map(|x| (x / l) as f32), a, b, c] {
                for x in v {
                    out.extend_from_slice(&x.to_le_bytes());
                }
            }
            out.extend_from_slice(&[0, 0]);
        }
        out
    }
}

pub fn tri_area(m: &Mesh, t: &[u32; 3]) -> f64 {
    let [a, b, c] = t.map(|i| d(m.v[i as usize]));
    norm(cross(sub(b, a), sub(c, a))) / 2.0
}

#[cfg(test)]
mod tests {
    #[test]
    fn weld_drops_sheets_and_copies() {
        let mut m = super::Mesh {
            v: vec![[0.0; 3], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            t: vec![[0, 1, 2], [0, 2, 1], [1, 2, 3], [2, 3, 1], [3, 1, 2]],
        };
        m.weld_clean();
        // the [0,1,2] / [0,2,1] sheet goes; [1,2,3] and its rotations are one face
        assert_eq!(m.t.len(), 1, "{:?}", m.t);
    }

    #[test]
    fn up_axes() {
        for (up, want) in [("y", [0.0, 0.0, 1.0]), ("x", [0.0, 0.0, 1.0]), ("-y", [0.0, 0.0, 1.0]), ("-x", [0.0, 0.0, 1.0]), ("-z", [0.0, 0.0, 1.0])] {
            let src = match up {
                "y" => [0.0, 1.0, 0.0],
                "x" => [1.0, 0.0, 0.0],
                "-y" => [0.0, -1.0, 0.0],
                "-x" => [-1.0, 0.0, 0.0],
                _ => [0.0, 0.0, -1.0],
            };
            let mut m = super::Mesh { v: vec![src, [0.0; 3]], t: vec![] };
            m.set_up(up).unwrap();
            assert_eq!(m.v[0], want, "{up}");
        }
        // a proper rotation keeps the volume sign
        let mut c = super::Mesh {
            v: vec![[0.0, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]],
            t: vec![[0, 2, 1], [0, 1, 3], [0, 3, 2], [1, 2, 3]],
        };
        let v0 = c.volume();
        c.set_up("x").unwrap();
        assert!((c.volume() - v0).abs() < 1e-9 && v0 > 0.0);
    }
}
