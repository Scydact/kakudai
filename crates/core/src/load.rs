//! Model loaders: STL (binary, ASCII), OBJ, PLY (ASCII, binary LE/BE), 3MF.
//! Every loader returns one welded mesh; polygons are fan-triangulated.

use crate::mesh::{Mesh, Welder};
use crate::stl::StlReader;
use std::collections::HashMap;
use std::io::Read;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    Stl,
    Obj,
    Ply,
    #[serde(rename = "3mf")]
    ThreeMf,
}

pub struct Loaded {
    pub mesh: Mesh,
    pub format: Format,
    /// Unit stated by the file (3MF only), in mm per file unit.
    pub unit_mm: Option<f64>,
}

/// Format from the file name, else from the first bytes.
pub fn detect(name: &str, b: &[u8]) -> Option<Format> {
    let ext = name.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "stl" => return Some(Format::Stl),
        "obj" => return Some(Format::Obj),
        "ply" => return Some(Format::Ply),
        "3mf" => return Some(Format::ThreeMf),
        _ => {}
    }
    if b.starts_with(b"ply") {
        Some(Format::Ply)
    } else if b.starts_with(b"PK\x03\x04") {
        Some(Format::ThreeMf)
    } else if b.len() >= 84 {
        Some(Format::Stl)
    } else {
        None
    }
}

pub fn load(name: &str, b: &[u8]) -> Result<Loaded, String> {
    let format = detect(name, b).ok_or("unknown file format (use .stl, .obj, .ply or .3mf)")?;
    let (mesh, unit_mm) = match format {
        Format::Stl => (load_stl(b), None),
        Format::Obj => (load_obj(b)?, None),
        Format::Ply => (load_ply(b)?, None),
        Format::ThreeMf => {
            let (m, u) = load_3mf(b)?;
            (m, Some(u))
        }
    };
    if mesh.t.is_empty() {
        return Err(format!("no triangles found in {name}"));
    }
    Ok(Loaded { mesh, format, unit_mm })
}

pub fn load_stl(b: &[u8]) -> Mesh {
    let mut w = Welder::default();
    let mut r = StlReader::new(b.len() as u64);
    r.feed(b, &mut |t| w.tri(t));
    r.finish(&mut |t| w.tri(t));
    w.finish()
}

/// Add a polygon as a fan; indices already resolved.
fn fan(t: &mut Vec<[u32; 3]>, poly: &[u32]) {
    for i in 1..poly.len().saturating_sub(1) {
        t.push([poly[0], poly[i], poly[i + 1]]);
    }
}

/// Weld duplicate vertex positions of an indexed mesh (OBJ and PLY may repeat them).
fn weld_indexed(v: Vec<[f32; 3]>, t: Vec<[u32; 3]>) -> Mesh {
    let mut w = Welder::default();
    let remap: Vec<u32> = v.iter().map(|&p| w.vertex(p)).collect();
    let mut m = w.finish();
    m.t = t.into_iter().map(|f| f.map(|i| remap[i as usize])).collect();
    m
}

pub fn load_obj(b: &[u8]) -> Result<Mesh, String> {
    let s = String::from_utf8_lossy(b);
    let mut v: Vec<[f32; 3]> = vec![];
    let mut t = vec![];
    let mut poly = vec![];
    for (ln, line) in s.lines().enumerate() {
        let mut it = line.split_ascii_whitespace();
        match it.next() {
            Some("v") => {
                let mut p = [0f32; 3];
                for x in p.iter_mut() {
                    *x = it.next().and_then(|s| s.parse().ok()).ok_or(format!("OBJ line {}: bad vertex", ln + 1))?;
                }
                v.push(p);
            }
            Some("f") => {
                poly.clear();
                for tok in it {
                    let i: i64 = tok.split('/').next().and_then(|s| s.parse().ok()).ok_or(format!("OBJ line {}: bad face", ln + 1))?;
                    let i = if i < 0 { v.len() as i64 + i } else { i - 1 };
                    if i < 0 || i >= v.len() as i64 {
                        return Err(format!("OBJ line {}: vertex index out of range", ln + 1));
                    }
                    poly.push(i as u32);
                }
                fan(&mut t, &poly);
            }
            _ => {}
        }
    }
    Ok(weld_indexed(v, t))
}

#[derive(Clone, Copy, PartialEq)]
enum Ty {
    I8,
    U8,
    I16,
    U16,
    I32,
    U32,
    F32,
    F64,
}

fn ty(s: &str) -> Result<Ty, String> {
    Ok(match s {
        "char" | "int8" => Ty::I8,
        "uchar" | "uint8" => Ty::U8,
        "short" | "int16" => Ty::I16,
        "ushort" | "uint16" => Ty::U16,
        "int" | "int32" => Ty::I32,
        "uint" | "uint32" => Ty::U32,
        "float" | "float32" => Ty::F32,
        "double" | "float64" => Ty::F64,
        _ => return Err(format!("PLY: unknown type {s}")),
    })
}

fn size(t: Ty) -> usize {
    match t {
        Ty::I8 | Ty::U8 => 1,
        Ty::I16 | Ty::U16 => 2,
        Ty::I32 | Ty::U32 | Ty::F32 => 4,
        Ty::F64 => 8,
    }
}

struct Prop {
    name: String,
    ty: Ty,
    list: Option<Ty>, // count type
}

struct Elem {
    name: String,
    n: usize,
    props: Vec<Prop>,
}

/// Reads PLY values from ASCII tokens or binary bytes.
struct PlyIn<'a> {
    b: &'a [u8],
    pos: usize,
    mode: u8, // 0 ascii, 1 LE, 2 BE
}

impl PlyIn<'_> {
    fn get(&mut self, t: Ty) -> Result<f64, String> {
        if self.mode == 0 {
            while self.pos < self.b.len() && self.b[self.pos].is_ascii_whitespace() {
                self.pos += 1;
            }
            let s = self.pos;
            while self.pos < self.b.len() && !self.b[self.pos].is_ascii_whitespace() {
                self.pos += 1;
            }
            return std::str::from_utf8(&self.b[s..self.pos]).ok().and_then(|x| x.parse().ok()).ok_or_else(|| "PLY: bad ASCII value".to_string());
        }
        let n = size(t);
        if self.pos + n > self.b.len() {
            return Err("PLY: file ends early".into());
        }
        let mut a = [0u8; 8];
        a[..n].copy_from_slice(&self.b[self.pos..self.pos + n]);
        if self.mode == 2 {
            a[..n].reverse();
        }
        self.pos += n;
        Ok(match t {
            Ty::I8 => a[0] as i8 as f64,
            Ty::U8 => a[0] as f64,
            Ty::I16 => i16::from_le_bytes([a[0], a[1]]) as f64,
            Ty::U16 => u16::from_le_bytes([a[0], a[1]]) as f64,
            Ty::I32 => i32::from_le_bytes([a[0], a[1], a[2], a[3]]) as f64,
            Ty::U32 => u32::from_le_bytes([a[0], a[1], a[2], a[3]]) as f64,
            Ty::F32 => f32::from_le_bytes([a[0], a[1], a[2], a[3]]) as f64,
            Ty::F64 => f64::from_le_bytes(a),
        })
    }
}

pub fn load_ply(b: &[u8]) -> Result<Mesh, String> {
    let end = b.windows(10).position(|w| w == b"end_header").ok_or("PLY: no end_header")?;
    let mut body = end + 10;
    while body < b.len() && b[body] != b'\n' {
        body += 1;
    }
    body += 1;
    let head = String::from_utf8_lossy(&b[..end]);
    let mut mode = None;
    let mut elems: Vec<Elem> = vec![];
    for line in head.lines() {
        let w: Vec<&str> = line.split_ascii_whitespace().collect();
        match w.as_slice() {
            ["format", f, ..] => {
                mode = Some(match *f {
                    "ascii" => 0,
                    "binary_little_endian" => 1,
                    "binary_big_endian" => 2,
                    _ => return Err(format!("PLY: unknown format {f}")),
                })
            }
            ["element", name, n] => elems.push(Elem { name: name.to_string(), n: n.parse().map_err(|_| "PLY: bad element count")?, props: vec![] }),
            ["property", "list", ct, it, name] => {
                let e = elems.last_mut().ok_or("PLY: property before element")?;
                e.props.push(Prop { name: name.to_string(), ty: ty(it)?, list: Some(ty(ct)?) });
            }
            ["property", t, name] => {
                let e = elems.last_mut().ok_or("PLY: property before element")?;
                e.props.push(Prop { name: name.to_string(), ty: ty(t)?, list: None });
            }
            _ => {}
        }
    }
    let mut r = PlyIn { b, pos: body, mode: mode.ok_or("PLY: no format line")? };
    let mut v: Vec<[f32; 3]> = vec![];
    let mut t = vec![];
    let mut poly: Vec<u32> = vec![];
    for e in &elems {
        let xyz: Vec<Option<usize>> = ["x", "y", "z"].iter().map(|n| e.props.iter().position(|p| p.name == *n)).collect();
        let face = e.props.iter().position(|p| p.list.is_some() && (p.name == "vertex_indices" || p.name == "vertex_index"));
        if e.name == "vertex" {
            v.reserve(e.n);
        }
        for _ in 0..e.n {
            let mut p = [0f32; 3];
            for (pi, pr) in e.props.iter().enumerate() {
                if let Some(ct) = pr.list {
                    let n = r.get(ct)? as usize;
                    let keep = e.name == "face" && Some(pi) == face;
                    poly.clear();
                    for _ in 0..n {
                        let x = r.get(pr.ty)?;
                        if keep {
                            poly.push(x as u32);
                        }
                    }
                    if keep {
                        if poly.iter().any(|&i| i as usize >= v.len()) {
                            return Err("PLY: face index out of range".into());
                        }
                        fan(&mut t, &poly);
                    }
                } else {
                    let x = r.get(pr.ty)?;
                    if e.name == "vertex" {
                        for k in 0..3 {
                            if xyz[k] == Some(pi) {
                                p[k] = x as f32;
                            }
                        }
                    }
                }
            }
            if e.name == "vertex" {
                v.push(p);
            }
        }
    }
    Ok(weld_indexed(v, t))
}

/// mm per 3MF unit.
fn unit_mm(u: &str) -> f64 {
    match u {
        "micron" => 0.001,
        "centimeter" => 10.0,
        "inch" => 25.4,
        "foot" => 304.8,
        "meter" => 1000.0,
        _ => 1.0,
    }
}

/// Tags of an XML document: (name, attributes, self-closing or end tag flag).
/// Enough for 3MF model files (no CDATA, comments are skipped).
struct Tags<'a> {
    s: &'a str,
    pos: usize,
}

struct Tag<'a> {
    name: &'a str,
    attrs: &'a str,
    end: bool,
    empty: bool,
}

impl<'a> Iterator for Tags<'a> {
    type Item = Tag<'a>;
    fn next(&mut self) -> Option<Tag<'a>> {
        loop {
            let i = self.s[self.pos..].find('<')? + self.pos;
            let j = self.s[i..].find('>')? + i;
            self.pos = j + 1;
            let inner = &self.s[i + 1..j];
            if inner.starts_with('?') || inner.starts_with('!') {
                continue;
            }
            let end = inner.starts_with('/');
            let inner = inner.trim_start_matches('/');
            let empty = inner.ends_with('/');
            let inner = inner.trim_end_matches('/');
            let (name, attrs) = inner.split_once(|c: char| c.is_ascii_whitespace()).unwrap_or((inner, ""));
            return Some(Tag { name, attrs, end, empty });
        }
    }
}

fn attr<'a>(attrs: &'a str, key: &str) -> Option<&'a str> {
    let mut rest = attrs;
    while let Some(eq) = rest.find('=') {
        let k = rest[..eq].trim();
        let r = rest[eq + 1..].trim_start();
        let q = r.chars().next()?;
        let r = &r[1..];
        let close = r.find(q)?;
        if k == key {
            return Some(&r[..close]);
        }
        rest = &r[close + 1..];
    }
    None
}

/// Strip a namespace prefix (`p:path` -> `path`).
fn local(n: &str) -> &str {
    n.rsplit(':').next().unwrap_or(n)
}

type M34 = [f64; 12];
const IDENT: M34 = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0];

fn parse_m(s: Option<&str>) -> M34 {
    let v: Vec<f64> = s.map(|s| s.split_ascii_whitespace().filter_map(|x| x.parse().ok()).collect()).unwrap_or_default();
    if v.len() == 12 {
        v.try_into().unwrap()
    } else {
        IDENT
    }
}

/// 3MF row-vector convention: p' = [x y z 1] * M.
fn apply(m: &M34, p: [f32; 3]) -> [f32; 3] {
    let (x, y, z) = (p[0] as f64, p[1] as f64, p[2] as f64);
    [0, 1, 2].map(|c| (x * m[c] + y * m[3 + c] + z * m[6 + c] + m[9 + c]) as f32)
}

/// a then b.
fn compose(a: &M34, b: &M34) -> M34 {
    let mut r = [0.0; 12];
    for row in 0..4 {
        for c in 0..3 {
            let (x, y, z, w) = (a[3 * row], a[3 * row + 1], a[3 * row + 2], if row == 3 { 1.0 } else { 0.0 });
            r[3 * row + c] = x * b[c] + y * b[3 + c] + z * b[6 + c] + w * b[9 + c];
        }
    }
    r
}

enum Obj3 {
    Mesh(Vec<[f32; 3]>, Vec<[u32; 3]>),
    Comps(Vec<(String, String, M34)>), // (file, objectid, transform)
}

fn parse_model(file: &str, s: &str, objs: &mut HashMap<(String, String), Obj3>, items: &mut Vec<(String, M34)>, unit: &mut f64) {
    let mut cur: Option<String> = None;
    let mut v = vec![];
    let mut t = vec![];
    let mut comps = vec![];
    let mut in_build = false;
    for tag in (Tags { s, pos: 0 }) {
        match (local(tag.name), tag.end) {
            ("model", false) => {
                if let Some(u) = attr(tag.attrs, "unit") {
                    *unit = unit_mm(u);
                }
            }
            ("object", false) => {
                cur = attr(tag.attrs, "id").map(String::from);
                v.clear();
                t.clear();
                comps.clear();
            }
            ("object", true) => {
                if let Some(id) = cur.take() {
                    let o = if comps.is_empty() { Obj3::Mesh(std::mem::take(&mut v), std::mem::take(&mut t)) } else { Obj3::Comps(std::mem::take(&mut comps)) };
                    objs.insert((file.to_string(), id), o);
                }
            }
            ("vertex", false) => {
                let g = |k| attr(tag.attrs, k).and_then(|x| x.parse::<f32>().ok()).unwrap_or(0.0);
                v.push([g("x"), g("y"), g("z")]);
            }
            ("triangle", false) => {
                let g = |k| attr(tag.attrs, k).and_then(|x| x.parse::<u32>().ok());
                if let (Some(a), Some(b), Some(c)) = (g("v1"), g("v2"), g("v3")) {
                    t.push([a, b, c]);
                }
            }
            ("component", false) => {
                let p = attr(tag.attrs, "p:path").or_else(|| attr(tag.attrs, "path")).map(|p| p.trim_start_matches('/').to_string()).unwrap_or_else(|| file.to_string());
                if let Some(id) = attr(tag.attrs, "objectid") {
                    comps.push((p, id.to_string(), parse_m(attr(tag.attrs, "transform"))));
                }
            }
            ("build", false) => in_build = !tag.empty,
            ("build", true) => in_build = false,
            ("item", false) if in_build => {
                if let Some(id) = attr(tag.attrs, "objectid") {
                    items.push((id.to_string(), parse_m(attr(tag.attrs, "transform"))));
                }
            }
            _ => {}
        }
    }
}

fn emit(objs: &HashMap<(String, String), Obj3>, key: &(String, String), m: &M34, depth: usize, w: &mut Welder) -> Result<(), String> {
    if depth > 16 {
        return Err("3MF: components nested too deep".into());
    }
    match objs.get(key).ok_or_else(|| format!("3MF: object {} not found in {}", key.1, key.0))? {
        Obj3::Mesh(v, t) => {
            let ids: Vec<u32> = v.iter().map(|&p| w.vertex(apply(m, p))).collect();
            for f in t {
                if f.iter().all(|&i| (i as usize) < ids.len()) {
                    w.mesh.t.push(f.map(|i| ids[i as usize]));
                }
            }
        }
        Obj3::Comps(c) => {
            for (file, id, cm) in c {
                emit(objs, &(file.clone(), id.clone()), &compose(cm, m), depth + 1, w)?;
            }
        }
    }
    Ok(())
}

/// All build items of a 3MF, transforms applied, in the file's unit.
/// Returns the mesh and mm per unit.
pub fn load_3mf(b: &[u8]) -> Result<(Mesh, f64), String> {
    let mut z = zip::ZipArchive::new(std::io::Cursor::new(b)).map_err(|e| format!("3MF: {e}"))?;
    let names: Vec<String> = z.file_names().filter_map(|n| n.ok().map(|n| n.into_owned())).filter(|n| n.to_ascii_lowercase().ends_with(".model")).collect();
    let main = names.iter().find(|n| n.eq_ignore_ascii_case("3D/3dmodel.model")).or(names.first()).cloned().ok_or("3MF: no .model file")?;
    let mut objs = HashMap::new();
    let mut unit = 1.0;
    let mut items = vec![];
    for n in &names {
        let mut s = String::new();
        z.by_name(n).map_err(|e| format!("3MF: {e}"))?.read_to_string(&mut s).map_err(|e| format!("3MF {n}: {e}"))?;
        let mut u = 1.0;
        let mut it = vec![];
        parse_model(n, &s, &mut objs, &mut it, &mut u);
        if *n == main {
            unit = u;
            items = it;
        }
    }
    let mut w = Welder::default();
    for (id, m) in &items {
        emit(&objs, &(main.clone(), id.clone()), m, 0, &mut w)?;
    }
    Ok((w.finish(), unit))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn obj_quad_and_negative_index() {
        let s = b"v 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nf 1/1 2/2 3/3 4/4\nf -4 -2 -1\n";
        let m = load_obj(s).unwrap();
        assert_eq!(m.v.len(), 4);
        assert_eq!(m.t, vec![[0, 1, 2], [0, 2, 3], [0, 2, 3]]);
    }

    fn ply_bin(be: bool) -> Vec<u8> {
        let fmt = if be { "binary_big_endian" } else { "binary_little_endian" };
        let mut b = format!("ply\nformat {fmt} 1.0\ncomment x\nelement vertex 3\nproperty float x\nproperty float y\nproperty float z\nproperty uchar red\nelement face 1\nproperty list uchar int vertex_indices\nend_header\n").into_bytes();
        for p in [[0f32, 0.0, 0.0], [2.0, 0.0, 0.0], [0.0, 3.0, 0.0]] {
            for x in p {
                b.extend_from_slice(&if be { x.to_be_bytes() } else { x.to_le_bytes() });
            }
            b.push(255);
        }
        b.push(3);
        for i in [0i32, 1, 2] {
            b.extend_from_slice(&if be { i.to_be_bytes() } else { i.to_le_bytes() });
        }
        b
    }

    #[test]
    fn ply_formats() {
        for be in [false, true] {
            let m = load_ply(&ply_bin(be)).unwrap();
            assert_eq!(m.t, vec![[0, 1, 2]]);
            assert_eq!(m.v[2], [0.0, 3.0, 0.0]);
        }
        let a = b"ply\nformat ascii 1.0\nelement vertex 3\nproperty float x\nproperty float y\nproperty float z\nelement face 1\nproperty list uchar int vertex_index\nend_header\n0 0 0\n1 0 0\n0 1 0\n3 0 1 2\n";
        assert_eq!(load_ply(a).unwrap().t.len(), 1);
    }

    #[test]
    fn threemf_round_trip_with_transform() {
        use crate::threemf::{plate_3mf, Obj};
        let tris = [[[0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]];
        let o = Obj { name: "a".into(), tris: &tris, min: [0.0; 3], size: [1.0, 1.0, 0.0], x: 10.0, y: 20.0, rot: false, plate: 1, modifiers: vec![], modifier_settings: vec![] };
        let z = plate_3mf(&[o], "t");
        let (m, u) = load_3mf(&z).unwrap();
        assert_eq!(u, 1.0);
        assert_eq!(m.t.len(), 1);
        assert!(m.v.contains(&[11.0, 20.0, 0.0]));
    }

    #[test]
    fn compose_order() {
        // scale 2 then translate x 5
        let s: M34 = [2.0, 0.0, 0.0, 0.0, 2.0, 0.0, 0.0, 0.0, 2.0, 0.0, 0.0, 0.0];
        let t: M34 = [1.0, 0.0, 0.0, 0.0, 1.0, 0.0, 0.0, 0.0, 1.0, 5.0, 0.0, 0.0];
        assert_eq!(apply(&compose(&s, &t), [1.0, 1.0, 1.0]), [7.0, 2.0, 2.0]);
    }
}
