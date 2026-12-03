//! Whole run: load, scale, repair, import, axis split, orient for printing,
//! pack plates, write files. Same code for CLI, desktop and WASM; the caller
//! supplies the clock (ms) and the log sink, and writes the returned files.

use crate::cut::{self, Cut, KernelReport};
use crate::load::{self, Format};
use crate::mesh::Mesh;
use crate::pack::pack_plates;
use crate::printers::{self, Printer};
use crate::repair::{self, RepairReport};
use crate::threemf::{self, Obj, Tri};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fmt::Write;

pub const DEFAULT_PRINTER: &str = "Bambu Lab P1S";

/// User settings; written next to the outputs so a run can be repeated.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    /// Unit of the input file (mm, cm, m, in, ft). Default: the file's own
    /// unit (3MF) or mm.
    pub units: Option<String>,
    /// Target longest side in mm (overrides units and scale).
    pub size_mm: Option<f64>,
    /// Scale factor applied after the unit conversion.
    pub scale: Option<f64>,
    /// Printer preset (OrcaSlicer list). Ignored when `bed_mm` is set.
    pub printer: Option<String>,
    /// Generic print volume W x D x H in mm instead of a printer.
    pub bed_mm: Option<[f64; 3]>,
    /// Free border kept around every part on the bed, mm.
    pub margin_mm: f64,
    pub max_parts: usize,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { units: None, size_mm: None, scale: None, printer: None, bed_mm: None, margin_mm: 2.0, max_parts: 200 }
    }
}

pub fn unit_mm(u: &str) -> Option<f64> {
    Some(match u.to_ascii_lowercase().as_str() {
        "mm" => 1.0,
        "cm" => 10.0,
        "m" => 1000.0,
        "in" | "inch" => 25.4,
        "ft" | "foot" => 304.8,
        _ => return None,
    })
}

#[derive(Serialize)]
pub struct InputInfo {
    pub name: String,
    pub format: Format,
    pub triangles: usize,
    pub vertices: usize,
    pub size_native: [f64; 3],
}

#[derive(Serialize)]
pub struct ScaleInfo {
    pub unit_mm: f64,
    pub unit_source: String,
    pub factor_to_mm: f64,
    pub size_mm: [f64; 3],
}

#[derive(Serialize)]
pub struct BedInfo {
    pub printer: Option<String>,
    /// usable print volume (W, D, H) mm, before the margin
    pub usable_mm: [f64; 3],
    pub margin_mm: f64,
}

#[derive(Serialize)]
pub struct PartInfo {
    pub name: String,
    pub node: usize,
    /// rotation applied for printing: "none", "X90" (Y axis up) or "Y90" (X axis up)
    pub orientation: &'static str,
    /// size in print orientation, mm
    pub size_mm: [f64; 3],
    pub volume_mm3: f64,
    pub triangles: usize,
    /// separate solid bodies in this part (a cut through two ears gives 2)
    pub bodies: usize,
    pub plate: usize,
}

#[derive(Serialize)]
pub struct Report {
    pub app: String,
    pub input: InputInfo,
    pub scale: ScaleInfo,
    pub repair: RepairReport,
    pub kernel: KernelReport,
    pub bed: BedInfo,
    pub cuts: Vec<Cut>,
    pub parts: Vec<PartInfo>,
    pub plates: usize,
    pub assembly: Vec<String>,
    pub warnings: Vec<String>,
    pub timings_ms: Vec<(String, f64)>,
}

pub struct Output {
    /// (relative path, bytes)
    pub files: Vec<(String, Vec<u8>)>,
    pub report: Report,
}

struct Clock<'a> {
    now: &'a dyn Fn() -> f64,
    t: f64,
    laps: Vec<(String, f64)>,
}

impl Clock<'_> {
    fn lap(&mut self, name: &str, log: &mut dyn FnMut(String)) {
        let n = (self.now)();
        let ms = ((n - self.t) * 10.0).round() / 10.0;
        log(format!("{name}: {ms} ms"));
        self.laps.push((name.to_string(), ms));
        self.t = n;
    }
}

/// Resolve the print volume: (printer, usable W D H, origin on the bed).
pub fn resolve_bed(s: &Settings) -> Result<(Option<&'static Printer>, [f64; 3], [f64; 2]), String> {
    if let Some(b) = s.bed_mm {
        if b.iter().any(|&x| x <= 0.0) {
            return Err("bed size must be positive".into());
        }
        return Ok((None, b, [0.0, 0.0]));
    }
    let p = printers::find(s.printer.as_deref().unwrap_or(DEFAULT_PRINTER))?;
    let (b, o) = p.usable();
    Ok((Some(p), b, o))
}

/// Rotate for printing: none, X90 (old Y becomes up) or Y90 (old X becomes up).
fn orient(m: &Mesh, o: &str) -> Mesh {
    let f = |p: [f32; 3]| match o {
        "X90" => [p[0], -p[2], p[1]],
        "Y90" => [p[2], p[1], -p[0]],
        _ => p,
    };
    let mut r = Mesh { v: m.v.iter().map(|&p| f(p)).collect(), t: m.t.clone() };
    r.to_origin();
    r
}

/// First orientation (upright preferred) whose height and footprint fit.
fn choose_orientation(size: [f64; 3], bed: [f64; 3]) -> &'static str {
    let opts = [("none", [size[0], size[1], size[2]]), ("X90", [size[0], size[2], size[1]]), ("Y90", [size[2], size[1], size[0]])];
    for (n, s) in opts {
        let foot = (s[0] <= bed[0] && s[1] <= bed[1]) || (s[1] <= bed[0] && s[0] <= bed[1]);
        if foot && s[2] <= bed[2] + 1e-9 {
            return n;
        }
    }
    "none"
}

pub fn run(name: &str, bytes: &[u8], s: &Settings, now: &dyn Fn() -> f64, log: &mut dyn FnMut(String)) -> Result<Output, String> {
    let mut clk = Clock { now, t: now(), laps: vec![] };
    let mut warnings = vec![];
    let (printer, usable, origin) = resolve_bed(s)?;
    let margin = s.margin_mm.max(0.0);
    let fit_bed = [usable[0] - 2.0 * margin, usable[1] - 2.0 * margin, usable[2] - margin];
    if fit_bed.iter().any(|&x| x <= 0.0) {
        return Err("margin is larger than the bed".into());
    }

    // load
    let l = load::load(name, bytes)?;
    let mut mesh = l.mesh;
    let input = InputInfo { name: name.to_string(), format: l.format, triangles: mesh.t.len(), vertices: mesh.v.len(), size_native: mesh.size() };
    log(format!("loaded {name}: {} triangles, {} vertices", input.triangles, input.vertices));
    clk.lap("load", log);

    // scale
    let (unit, unit_source) = match (&s.units, l.unit_mm) {
        (Some(u), _) => (unit_mm(u).ok_or(format!("unknown unit '{u}' (mm, cm, m, in, ft)"))?, "settings".to_string()),
        (None, Some(u)) => (u, "file".to_string()),
        (None, None) => (1.0, "assumed mm".to_string()),
    };
    let longest = input.size_native.iter().cloned().fold(0.0, f64::max);
    if longest <= 0.0 {
        return Err("the model has no extent".into());
    }
    let factor = match (s.size_mm, s.scale) {
        (Some(sz), _) => sz / longest,
        (None, Some(k)) => unit * k,
        (None, None) => unit,
    };
    mesh.scale(factor);
    mesh.to_origin();
    let size_mm = mesh.size();
    let long_mm = size_mm.iter().cloned().fold(0.0, f64::max);
    if long_mm < 10.0 {
        warnings.push(format!("model is only {long_mm:.2} mm long; set the unit or a target size"));
    }
    log(format!("size {:.1} x {:.1} x {:.1} mm (factor {})", size_mm[0], size_mm[1], size_mm[2], crate::fmt_g(factor, 6)));

    // repair
    let rep = repair::repair(&mut mesh);
    log(format!(
        "repair: {} holes filled, {} faces flipped, {} duplicates and {} degenerate removed, {} open edges left",
        rep.holes.len(), rep.flipped, rep.duplicates_removed, rep.degenerate_removed, rep.open_edges_left
    ));
    warnings.extend(rep.warnings.iter().map(|w| format!("repair: {w}")));
    clk.lap("repair", log);
    if !rep.closed() {
        warnings.push("the mesh is not closed after repair; cutting may fail or give open parts".into());
    }

    // kernel
    let solid = cut::import(&mesh, rep.self_intersecting_pairs > 0)?;
    log(format!("kernel: import {}, self-intersections {}, engine {}", solid.report.import, solid.report.self_intersections, solid.report.engine));
    if solid.report.self_intersections {
        warnings.push("the mesh intersects itself; using the robust boolean engine (slower)".into());
    }
    clk.lap("import", log);
    drop(mesh);

    // split
    let sp = cut::split_axis(&solid.man, solid.engine, fit_bed, s.max_parts, log)?;
    warnings.extend(sp.warnings.iter().cloned());
    clk.lap("split", log);

    // name parts by position: bottom to top, then front to back, then left to right
    let mut parts: Vec<(usize, Mesh, usize)> = sp.parts.iter().map(|(id, m)| (*id, cut::from_manifold(m), m.decompose().len())).collect();
    let key = |m: &Mesh| {
        let (lo, _) = m.bounds();
        (lo[2].round() as i64, lo[1].round() as i64, lo[0].round() as i64)
    };
    parts.sort_by_key(|(_, m, _)| key(m));
    let names: Vec<String> = (1..=parts.len()).map(|i| format!("P{i:02}")).collect();
    let mut node_name: HashMap<usize, Vec<String>> = HashMap::new();
    for ((id, _, _), n) in parts.iter().zip(&names) {
        node_name.insert(*id, vec![n.clone()]);
    }
    for c in sp.cuts.iter().rev() {
        let mut v = node_name[&c.below].clone();
        v.extend(node_name[&c.above].iter().cloned());
        v.sort();
        node_name.insert(c.parent, v);
    }
    let label = |id: usize| {
        let v = &node_name[&id];
        if v.len() == 1 { v[0].clone() } else { format!("[{}]", v.join("+")) }
    };
    let assembly: Vec<String> = sp
        .cuts
        .iter()
        .rev()
        .enumerate()
        .map(|(i, c)| format!("{}. glue {} (below) to {} (above) at the {} = {:.1} mm cut", i + 1, label(c.below), label(c.above), c.axis, c.at_mm))
        .collect();

    // orient and pack
    let printed: Vec<(Mesh, &'static str)> = parts
        .iter()
        .map(|(_, m, _)| {
            let o = choose_orientation(m.size(), fit_bed);
            (orient(m, o), o)
        })
        .collect();
    let feet: Vec<(f64, f64)> = printed.iter().map(|(m, _)| {
        let sz = m.size();
        (sz[0], sz[1])
    }).collect();
    let plates = pack_plates(&feet, fit_bed[0], fit_bed[1]);
    let mut place = vec![(0usize, 0.0, 0.0, false); parts.len()];
    for (pi, pl) in plates.iter().enumerate() {
        for p in pl {
            place[p.piece] = (pi + 1, origin[0] + margin + p.x, origin[1] + margin + p.y, p.rot);
        }
    }
    clk.lap("orient + pack", log);

    // files
    let mut files: Vec<(String, Vec<u8>)> = vec![];
    let mut infos = vec![];
    for (i, ((id, _, bodies), (m, o))) in parts.iter().zip(&printed).enumerate() {
        files.push((format!("parts/{}.stl", names[i]), m.to_stl(&format!("kakudai {}", names[i]))));
        infos.push(PartInfo { name: names[i].clone(), node: *id, orientation: o, size_mm: m.size(), volume_mm3: m.volume(), triangles: m.t.len(), bodies: *bodies, plate: place[i].0 });
        if *bodies > 1 {
            warnings.push(format!("{} has {} separate bodies", names[i], bodies));
        }
    }
    let tris: Vec<Vec<Tri>> = printed.iter().map(|(m, _)| m.t.iter().map(|t| t.map(|j| m.v[j as usize])).collect()).collect();
    let objs: Vec<Obj> = (0..parts.len())
        .map(|i| {
            let (plate, x, y, rot) = place[i];
            Obj { name: names[i].clone(), tris: &tris[i], min: [0.0; 3], size: printed[i].0.size(), x, y, rot, plate }
        })
        .collect();
    let stem = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let stem = stem.rsplit_once('.').map(|(a, _)| a).unwrap_or(stem);
    for p in 1..=plates.len() {
        let on: Vec<Obj> = objs.iter().filter(|o| o.plate == p).map(|o| Obj { name: o.name.clone(), tris: o.tris, min: o.min, size: o.size, x: o.x - origin[0], y: o.y - origin[1], rot: o.rot, plate: 1 }).collect();
        files.push((format!("plates/plate_{p:02}.3mf"), threemf::plate_3mf(&on, &format!("{stem} plate {p}"))));
    }
    if let Some(pr) = printer {
        let n = plates.len();
        let chunks = n.div_ceil(threemf::MAX_PLATES);
        for c in 0..chunks {
            let first = c * threemf::MAX_PLATES + 1;
            let last = (first + threemf::MAX_PLATES - 1).min(n);
            let on: Vec<Obj> = objs.iter().filter(|o| o.plate >= first && o.plate <= last).map(|o| Obj { name: o.name.clone(), tris: o.tris, min: o.min, size: o.size, x: o.x, y: o.y, rot: o.rot, plate: o.plate - first + 1 }).collect();
            let fname = if chunks == 1 { "project.3mf".to_string() } else { format!("project_{first:02}-{last:02}.3mf") };
            files.push((fname, threemf::project_3mf(&on, last - first + 1, first, pr, stem)));
        }
    }
    let mut asm = String::new();
    let _ = writeln!(asm, "kakudai assembly: {stem}, {} parts, {} cuts\n", parts.len(), sp.cuts.len());
    for (i, p) in infos.iter().enumerate() {
        let _ = writeln!(asm, "{}  {:.0} x {:.0} x {:.0} mm  plate {}{}", p.name, p.size_mm[0], p.size_mm[1], p.size_mm[2], p.plate, if infos[i].bodies > 1 { format!("  ({} bodies)", p.bodies) } else { String::new() });
    }
    asm.push('\n');
    for a in &assembly {
        let _ = writeln!(asm, "{a}");
    }
    files.push(("assembly.txt".into(), asm.into_bytes()));
    files.push(("settings.json".into(), serde_json::to_vec_pretty(s).unwrap()));
    clk.lap("write", log);

    let report = Report {
        app: format!("kakudai {}", env!("CARGO_PKG_VERSION")),
        input,
        scale: ScaleInfo { unit_mm: unit, unit_source, factor_to_mm: factor, size_mm },
        repair: rep,
        kernel: solid.report,
        bed: BedInfo { printer: printer.map(|p| p.name.clone()), usable_mm: usable, margin_mm: margin },
        cuts: sp.cuts,
        parts: infos,
        plates: plates.len(),
        assembly,
        warnings,
        timings_ms: clk.laps,
    };
    files.push(("report.json".into(), serde_json::to_vec_pretty(&report).unwrap()));
    Ok(Output { files, report })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bar_end_to_end() {
        // 30 x 30 x 600 bar as STL, split for a 256 mm bed
        let bar = manifold_rust::manifold::Manifold::cube(manifold_rust::linalg::Vec3::new(30.0, 30.0, 600.0), false);
        let stl = cut::from_manifold(&bar).to_stl("bar");
        let s = Settings { bed_mm: Some([256.0, 256.0, 256.0]), ..Default::default() };
        let out = run("bar.stl", &stl, &s, &|| 0.0, &mut |_| {}).unwrap();
        let r = &out.report;
        assert_eq!(r.parts.len(), 3, "{:?}", r.cuts);
        assert_eq!(r.assembly.len(), 2);
        assert!(r.parts.iter().all(|p| p.size_mm[2] <= 254.0 + 1e-6));
        assert!(out.files.iter().any(|(n, _)| n == "plates/plate_01.3mf"));
        assert!(!out.files.iter().any(|(n, _)| n == "project.3mf"));
        // every part STL reloads as a closed mesh
        for (n, b) in out.files.iter().filter(|(n, _)| n.ends_with(".stl")) {
            let mut m = load::load_stl(b);
            let rr = repair::repair(&mut m);
            assert!(rr.closed() && rr.holes.is_empty(), "{n}");
        }
    }
}
