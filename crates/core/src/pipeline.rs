//! Whole run: load, scale, repair, import, axis split, orient for printing,
//! pack plates, write files. Same code for CLI, desktop and WASM; the caller
//! supplies the clock (ms) and the log sink, and writes the returned files.

use crate::connect::{self, ConnSettings, Connector, Kind};
use crate::cut::{self, Cut, KernelReport};
use crate::search::{self, Mode, SearchReport, SearchSettings};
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
    pub connectors: ConnSettings,
    pub search: SearchSettings,
    /// Fixed cuts (e.g. edited by the user), applied in order instead of the
    /// search; parts that still miss the bed then get axis cuts.
    pub plan: Option<Vec<PlanCut>>,
    /// Which file axis points up: z (default), y, x, -z, -y, -x.
    pub up: String,
    /// Areas painted as "do not cut here", in scaled model mm (after `up`,
    /// scaling and moving the model's min corner to the origin).
    pub protect: Vec<cut::Protect>,
    /// Resin printing: hollow to a wall thickness, drain and vent holes in
    /// parts whose cavity stays closed. None = solid.
    pub hollow: Option<crate::hollow::HollowSettings>,
}

/// One planned cut: split node `parent` by the plane normal . p = d.
/// Node ids: the root is 0; cut k (0-based) makes nodes 2k+1 (below) and 2k+2 (above).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PlanCut {
    pub parent: usize,
    pub normal: [f64; 3],
    pub d: f64,
}

impl Default for Settings {
    fn default() -> Self {
        Settings { units: None, size_mm: None, scale: None, printer: None, bed_mm: None, margin_mm: 2.0, max_parts: 200, connectors: ConnSettings::default(), search: SearchSettings::default(), plan: None, up: "z".into(), protect: vec![], hollow: None }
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
    /// rotation applied for printing: "none", "X90" (Y axis up) or "Y90" (X axis up);
    /// "OBB..." when the part was first turned into its minimum bounding box frame
    pub orientation: &'static str,
    /// size in print orientation, mm
    pub size_mm: [f64; 3],
    pub volume_mm3: f64,
    pub triangles: usize,
    /// separate solid bodies in this part (a cut through two ears gives 2)
    pub bodies: usize,
    pub plate: usize,
    /// rough PLA use and print time (see `estimate`); slice for real numbers
    pub filament_g: f64,
    pub print_hours: f64,
}

#[derive(Serialize)]
pub struct Report {
    pub app: String,
    pub input: InputInfo,
    pub scale: ScaleInfo,
    pub repair: RepairReport,
    pub kernel: KernelReport,
    pub bed: BedInfo,
    pub search: Option<SearchReport>,
    pub hollow: Option<crate::hollow::HollowReport>,
    /// drain and vent holes: (part name, point on the cavity wall)
    pub drain_holes: Vec<(String, [f64; 3])>,
    pub cuts: Vec<Cut>,
    pub connectors: Vec<Connector>,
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
    /// parts in assembled position (scaled model mm), same order as `report.parts`, for previews
    pub assembled: Vec<Mesh>,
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
/// Rough filament (g, PLA 1.24 g/cm3) and print time (h) for a part as printed:
/// walls of EST_SHELL_MM over the surface (capped at the volume) printed at
/// EST_WALL_MM3_S, EST_INFILL of the rest at EST_INFILL_MM3_S, plus EST_LAYER_S
/// per 0.2 mm layer. Constants from two OrcaSlicer 2.5.3 slices (car shell on
/// an A1 mini, bunny part on a P1S; docs/M4.md). Inferred.
pub fn estimate(m: &Mesh) -> (f64, f64) {
    let vol = m.volume().abs();
    let shell = (m.area() * EST_SHELL_MM).min(vol);
    let infill = (vol - shell) * EST_INFILL;
    let grams = (shell + infill) * 1.24e-3;
    let layers = m.size()[2] / 0.2;
    let hours = (shell / EST_WALL_MM3_S + infill / EST_INFILL_MM3_S + layers * EST_LAYER_S) / 3600.0;
    (grams, hours)
}
pub const EST_SHELL_MM: f64 = 0.84;
pub const EST_INFILL: f64 = 0.15;
pub const EST_WALL_MM3_S: f64 = 7.0;
pub const EST_INFILL_MM3_S: f64 = 20.0;
pub const EST_LAYER_S: f64 = 4.0;

/// `x` turned and moved exactly like `orient(m, o)` moves `m`.
fn orient_like(m: &Mesh, x: &Mesh, o: &str) -> Mesh {
    let f = |p: [f32; 3]| match o {
        "X90" => [p[0], -p[2], p[1]],
        "Y90" => [p[2], p[1], -p[0]],
        _ => p,
    };
    let turned = Mesh { v: m.v.iter().map(|&p| f(p)).collect(), t: m.t.clone() };
    let (lo, _) = turned.bounds();
    Mesh { v: x.v.iter().map(|&p| { let q = f(p); [0, 1, 2].map(|k| (q[k] as f64 - lo[k]) as f32) }).collect(), t: x.t.clone() }
}

fn orient(m: &Mesh, o: &str) -> Mesh {
    let f = |p: [f32; 3]| match o {
        "X90" => [p[0], -p[2], p[1]],
        "Y90" => [p[2], p[1], -p[0]],
        _ => p,
    };
    let mut r = Mesh { v: m.v.iter().map(|&p| f(p)).collect(), t: m.t.clone() };
    r.to_origin();
    r.weld_clean();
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

fn cut_text(c: &Cut) -> String {
    if c.axis == "tilted" {
        let n = c.plane.n;
        format!("tilted, normal {:.2} {:.2} {:.2}", n[0], n[1], n[2])
    } else {
        format!("{} = {:.1} mm", c.axis, c.plane.d)
    }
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
    mesh.set_up(&s.up)?;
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
    // resin: hollow before cutting, so cut parts are open shells
    let mut solid = solid;
    // the search plans on the solid outside (a hollow shell simplifies badly
    // into a proxy); the plan is then applied to the hollow model
    let search_solid = solid.man.clone();
    let mut hollow_rep = None;
    if let Some(hs) = &s.hollow {
        let (cav, r) = crate::hollow::cavity(&mesh, hs);
        log(format!("hollow: wall {} mm, voxel {:.2} mm, grid {:?}, cavity {:.0} cm3", crate::g(hs.wall_mm), r.voxel_mm, r.grid, r.cavity_mm3 / 1000.0));
        match cav {
            Some(c) => solid.man = solid.man.difference(&c),
            None => warnings.push("hollow: the model is thinner than twice the wall everywhere; printed solid".into()),
        }
        hollow_rep = Some(r);
        clk.lap("hollow", log);
    }
    drop(mesh);

    // split
    // plugs stick out of the cut face: keep room for them on the bed
    let cs = &s.connectors;
    let peg = match cs.kind {
        Kind::Plug => cs.depth_ratio * cs.diameter_mm.unwrap_or_else(|| cs.presets_mm.iter().cloned().fold(0.0, f64::max)),
        Kind::Lip => cs.lip_length_mm,
        _ => 0.0,
    };
    let split_bed = fit_bed.map(|x| x - peg);
    if split_bed.iter().any(|&x| x <= 0.0) {
        return Err("the bed is too small for the plugs".into());
    }
    let mut search_rep = None;
    let plan = if let Some(p) = &s.plan {
        log(format!("using {} planned cuts", p.len()));
        p.iter().map(|c| (c.parent, cut::Plane::new(c.normal, c.d))).collect()
    } else if s.search.mode == Mode::Beam {
        let conn_d = cs.diameter_mm.unwrap_or(3.0);
        let (plan, r) = search::search(&search_solid, split_bed, s.max_parts, &s.search, conn_d, cs.wall_mm, &s.protect, log);
        log(format!("search: {} cuts planned, score {:.3}, {} candidates scored, {} fully", plan.len(), r.score, r.candidates_scored, r.candidates_full));
        search_rep = Some(r);
        clk.lap("search", log);
        plan
    } else {
        vec![]
    };
    // parts that still miss the bed after planned cuts: searched cuts in search mode, else axis cuts
    let mut axis = cut::AxisChooser { protect: s.protect.clone() };
    let mut searched = search::SearchChooser { settings: s.search.clone(), conn_d: cs.diameter_mm.unwrap_or(3.0), wall: cs.wall_mm, protect: s.protect.clone(), max_parts: s.max_parts };
    let chooser: &mut dyn cut::Chooser = if s.search.mode == Mode::Beam { &mut searched } else { &mut axis };
    let sp = cut::split_plan(&solid.man, split_bed, s.max_parts, &plan, chooser, log)?;
    for (ci, c) in sp.cuts.iter().enumerate() {
        // a cut whose face runs through a painted area
        let face = sp.sections[ci].face.to_polygons();
        for z in s.protect.iter().filter(|z| z.weight > 0.0) {
            let h = c.plane.dist(z.center);
            if h.abs() < 0.6 * z.radius {
                let l = c.plane.local(z.center);
                if connect::inside(&face, l[0], l[1]) {
                    warnings.push(format!("cut {} passes through a protected area (at {:.0}, {:.0}, {:.0} mm)", c.index, z.center[0], z.center[1], z.center[2]));
                    break;
                }
            }
        }
    }
    if sp.cuts.len() > plan.len() && !plan.is_empty() {
        let n = sp.cuts.len() - plan.len();
        warnings.push(if s.plan.is_some() {
            format!("the given cuts left parts too big for the bed; {n} cut(s) were added")
        } else {
            format!("{n} extra axis cut(s) were needed after the planned ones (proxy and full mesh differ)")
        });
    }
    warnings.extend(sp.warnings.iter().cloned());
    clk.lap("split", log);

    // name parts by position: bottom to top, then front to back, then left to right
    let mut order: Vec<usize> = (0..sp.parts.len()).collect();
    let key = |i: usize| {
        let (lo, _) = cut::bbox(&sp.parts[i].1);
        (lo[2].round() as i64, lo[1].round() as i64, lo[0].round() as i64)
    };
    order.sort_by_key(|&i| key(i));
    let names: Vec<String> = (1..=order.len()).map(|i| format!("P{i:02}")).collect();
    let leaf_name: HashMap<usize, String> = order.iter().zip(&names).map(|(&i, n)| (sp.parts[i].0, n.clone())).collect();

    // connectors and engraved names
    let pl = connect::place(&sp, cs);
    warnings.extend(pl.warnings.iter().cloned());
    let no_room = pl.warnings.iter().filter(|w| w.contains("no room for a pin")).count();
    if cs.kind != Kind::Lip && no_room > 0 && pl.connectors.len() < no_room {
        warnings.push("most cut faces are too thin for pins: for thin shells (car bodies) use lip joints (Thin shell, or --shell)".into());
    }
    let ops = connect::geometry(&sp, &pl, cs);
    let (eng, eng_warn) = connect::engravings(&sp, &pl, cs, &leaf_name);
    if eng_warn.len() > 2 {
        warnings.push(format!("{} parts have no cut face with room for an engraved name (thin walls); the plate files still name them", eng_warn.len()));
    } else {
        warnings.extend(eng_warn);
    }
    log(format!("connectors: {} ({:?})", pl.connectors.len(), cs.kind));
    let mut parts: Vec<(usize, Mesh, usize)> = vec![];
    let mut drain_holes: Vec<(String, [f64; 3])> = vec![];
    // joint modifier volumes per part, kept in the same coordinates as the part mesh
    let mut mods: Vec<Vec<Mesh>> = vec![];
    let mut rotated: std::collections::HashSet<usize> = Default::default();
    let mut assembled: Vec<Mesh> = vec![];
    for &i in &order {
        let (id, m) = &sp.parts[i];
        let mut m = m.clone();
        if let Some(o) = ops.get(id) {
            m = connect::apply(&m, &o.add, &[]);
            let with_add = m.volume();
            m = connect::apply(&m, &[], &o.sub);
            let removed = with_add - m.volume();
            if o.expect_removed > 0.0 && removed < 0.97 * o.expect_removed {
                warnings.push(format!(
                    "{}: a connector hole breaks through the surface ({:.0} of {:.0} mm³ removed); check the part",
                    leaf_name[id], removed, o.expect_removed
                ));
            }
        }
        if let Some(hs) = &s.hollow {
            for (h, at) in crate::hollow::drain_holes(&m, hs) {
                m = m.difference(&h);
                drain_holes.push((leaf_name[id].clone(), at));
            }
        }
        if let Some(e) = eng.get(id) {
            m = m.difference(e);
        }
        // a part that only fits in its minimum-OBB frame is rotated into it for printing
        let mut mesh = cut::from_manifold(&m);
        mesh.drop_tiny_pieces(5.0);
        assembled.push(mesh.clone());
        let mut pm: Vec<Mesh> = if cs.joint_infill_percent.is_some() || cs.joint_wall_loops.is_some() {
            connect::joint_modifiers(&sp, *id, &m, cs.joint_zone_mm).iter().map(cut::from_manifold).collect()
        } else {
            vec![]
        };
        if !cut::fits(cut::size_of(&m), split_bed) && cut::fits_part(&m, split_bed) {
            let ob = cut::part_obb(&m);
            let a = ob.axes;
            let rot = |v: &mut [f32; 3]| {
                let p = crate::mesh::d(*v);
                *v = [0, 1, 2].map(|k| crate::mesh::dot(p, a[k]) as f32);
            };
            mesh.v.iter_mut().for_each(rot);
            let (lo, _) = mesh.bounds();
            mesh.to_origin();
            for x in pm.iter_mut() {
                x.v.iter_mut().for_each(rot);
                x.v.iter_mut().for_each(|v| *v = [0, 1, 2].map(|k| (v[k] as f64 - lo[k]) as f32));
            }
            rotated.insert(*id);
        }
        let bodies = mesh.bodies();
        parts.push((*id, mesh, bodies));
        mods.push(pm);
    }
    clk.lap("connectors", log);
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
        .map(|(i, c)| format!("{}. glue {} (below) to {} (above) at cut {} ({})", i + 1, label(c.below), label(c.above), c.index, cut_text(c)))
        .collect();

    let mut per_cut: HashMap<usize, Vec<&Connector>> = HashMap::new();
    for c in &pl.connectors {
        per_cut.entry(c.cut).or_default().push(c);
    }
    let pin_text = |cut: usize| match per_cut.get(&cut) {
        None => ", no connector: glue only".to_string(),
        Some(v) => {
            let mut sizes: Vec<String> = v.iter().map(|c| crate::g(c.diameter_mm)).collect();
            sizes.dedup();
            match v[0].kind {
                Kind::Dowel => format!(", {} pin(s) Ø{} mm x {} mm", v.len(), sizes.join("/"), crate::g(v[0].length_mm)),
                Kind::Lip => format!(", {} lip(s) {} mm wide (slide the lip of the lower part into the upper part, glue)", v.len(), crate::g(v[0].diameter_mm)),
                _ => format!(", {} plug(s) Ø{} mm", v.len(), sizes.join("/")),
            }
        }
    };
    let assembly: Vec<String> = assembly.into_iter().zip(sp.cuts.iter().rev()).map(|(a, c)| a + &pin_text(c.index)).collect();

    // orient and pack
    let mut printed_mods: Vec<Vec<Mesh>> = vec![];
    let printed: Vec<(Mesh, &'static str)> = parts
        .iter()
        .enumerate()
        .map(|(pi, (id, m, _))| {
            let o = choose_orientation(m.size(), fit_bed);
            printed_mods.push(mods[pi].iter().map(|x| orient_like(m, x, o)).collect());
            let label = if rotated.contains(id) {
                match o {
                    "X90" => "OBB X90",
                    "Y90" => "OBB Y90",
                    _ => "OBB",
                }
            } else {
                o
            };
            (orient(m, o), label)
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
        let (filament_g, print_hours) = estimate(m);
        infos.push(PartInfo { name: names[i].clone(), node: *id, orientation: o, size_mm: m.size(), volume_mm3: m.volume(), triangles: m.t.len(), bodies: *bodies, plate: place[i].0, filament_g, print_hours });
        let pe = m.pinched_edges();
        if pe > 0 {
            warnings.push(format!("{}: {pe} edges where surfaces touch (non-manifold in the STL); slicers usually repair this", names[i]));
        }
        if *bodies > 1 {
            warnings.push(format!("{} has {} separate bodies", names[i], bodies));
        }
    }
    let tris: Vec<Vec<Tri>> = printed.iter().map(|(m, _)| m.t.iter().map(|t| t.map(|j| m.v[j as usize])).collect()).collect();
    let mut mod_settings: Vec<(String, String)> = vec![];
    if let Some(p) = cs.joint_infill_percent {
        mod_settings.push(("sparse_infill_density".into(), format!("{p}%")));
    }
    if let Some(w) = cs.joint_wall_loops {
        mod_settings.push(("wall_loops".into(), w.to_string()));
    }
    let mod_tris: Vec<Vec<Vec<Tri>>> = printed_mods.iter().map(|ms| ms.iter().map(|m| m.t.iter().map(|t| t.map(|j| m.v[j as usize])).collect()).collect()).collect();
    let objs: Vec<Obj> = (0..parts.len())
        .map(|i| {
            let (plate, x, y, rot) = place[i];
            Obj { name: names[i].clone(), tris: &tris[i], min: [0.0; 3], size: printed[i].0.size(), x, y, rot, plate, modifiers: mod_tris[i].clone(), modifier_settings: mod_settings.clone() }
        })
        .collect();
    let stem = name.rsplit(['/', '\\']).next().unwrap_or(name);
    let stem = stem.rsplit_once('.').map(|(a, _)| a).unwrap_or(stem);
    for p in 1..=plates.len() {
        let on: Vec<Obj> = objs.iter().filter(|o| o.plate == p).map(|o| Obj { name: o.name.clone(), tris: o.tris, min: o.min, size: o.size, x: o.x - origin[0], y: o.y - origin[1], rot: o.rot, plate: 1, modifiers: vec![], modifier_settings: vec![] }).collect();
        files.push((format!("plates/plate_{p:02}.3mf"), threemf::plate_3mf(&on, &format!("{stem} plate {p}"))));
    }
    if let Some(pr) = printer {
        let n = plates.len();
        let chunks = n.div_ceil(threemf::MAX_PLATES);
        for c in 0..chunks {
            let first = c * threemf::MAX_PLATES + 1;
            let last = (first + threemf::MAX_PLATES - 1).min(n);
            let on: Vec<Obj> = objs.iter().filter(|o| o.plate >= first && o.plate <= last).map(|o| Obj { name: o.name.clone(), tris: o.tris, min: o.min, size: o.size, x: o.x, y: o.y, rot: o.rot, plate: o.plate - first + 1, modifiers: o.modifiers.clone(), modifier_settings: o.modifier_settings.clone() }).collect();
            let fname = if chunks == 1 { "project.3mf".to_string() } else { format!("project_{first:02}-{last:02}.3mf") };
            files.push((fname, threemf::project_3mf(&on, last - first + 1, first, pr, stem)));
        }
    }
    if let Some(p) = connect::pins(&pl) {
        files.push(("pins.stl".into(), cut::from_manifold(&p).to_stl("kakudai pins")));
    }
    if cs.coupon {
        if let Some(c) = connect::coupon(&pl, cs) {
            files.push(("fit_coupon.stl".into(), cut::from_manifold(&c).to_stl("kakudai fit coupon")));
        }
    }
    let mut asm = String::new();
    let _ = writeln!(asm, "kakudai assembly: {stem}, {} parts, {} cuts\n", parts.len(), sp.cuts.len());
    for (i, p) in infos.iter().enumerate() {
        let _ = writeln!(asm, "{}  {:.0} x {:.0} x {:.0} mm  plate {}  about {:.0} g, {:.1} h{}", p.name, p.size_mm[0], p.size_mm[1], p.size_mm[2], p.plate, p.filament_g, p.print_hours, if infos[i].bodies > 1 { format!("  ({} bodies)", p.bodies) } else { String::new() });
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
        search: search_rep,
        hollow: hollow_rep,
        drain_holes,
        cuts: sp.cuts.clone(),
        connectors: pl.connectors.clone(),
        parts: infos,
        plates: plates.len(),
        assembly,
        warnings,
        timings_ms: clk.laps,
    };
    files.push(("report.json".into(), serde_json::to_vec_pretty(&report).unwrap()));
    Ok(Output { files, report, assembled })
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
            assert!(rr.closed() && rr.holes.is_empty(), "{n} {rr:?}");
        }
    }

    #[test]
    fn pen_small_pins() {
        use manifold_rust::linalg::Vec3;
        use manifold_rust::manifold::Manifold;
        // 7 mm pen, 500 mm long, with a cone tip
        let body = Manifold::cylinder(470.0, 3.5, 3.5, 48);
        let tip = Manifold::cylinder(30.0, 3.5, 0.5, 48).translate(Vec3::new(0.0, 0.0, 470.0));
        let pen = body.union(&tip);
        let stl = cut::from_manifold(&pen).to_stl("pen");
        let s = Settings { bed_mm: Some([200.0, 200.0, 200.0]), ..Default::default() };
        let out = run("pen.stl", &stl, &s, &|| 0.0, &mut |_| {}).unwrap();
        let r = &out.report;
        assert_eq!(r.parts.len(), 3);
        // 7 mm section: 4 mm pins (5 mm leaves no 1.2 mm wall), one per cut
        assert!(r.connectors.iter().all(|c| c.diameter_mm == 4.0), "{:?}", r.connectors);
        assert_eq!(r.connectors.len(), 2);
        assert!(out.files.iter().any(|(n, _)| n == "pins.stl"));
        assert!(out.files.iter().any(|(n, _)| n == "fit_coupon.stl"));
        let st: Settings = serde_json::from_slice(&out.files.iter().find(|(n, _)| n == "settings.json").unwrap().1).unwrap();
        assert_eq!(st.connectors.kind, Kind::Dowel);
    }

    #[test]
    fn fixed_plan_is_used() {
        use manifold_rust::linalg::Vec3;
        use manifold_rust::manifold::Manifold;
        let bar = Manifold::cube(Vec3::new(40.0, 40.0, 500.0), false);
        let stl = cut::from_manifold(&bar).to_stl("bar");
        // one cut at z = 300: the lower part (300 mm) still misses a 256 mm bed, so an axis cut follows
        let s = Settings { bed_mm: Some([256.0; 3]), plan: Some(vec![PlanCut { parent: 0, normal: [0.0, 0.0, 1.0], d: 300.0 }]), ..Default::default() };
        let out = run("bar.stl", &stl, &s, &|| 0.0, &mut |_| {}).unwrap();
        let c = &out.report.cuts;
        assert_eq!(c.len(), 2, "{c:?}");
        assert!((c[0].plane.d - 300.0).abs() < 1e-9);
        assert!(out.report.search.is_none());
    }

    #[test]
    fn search_avoids_protected_zone() {
        use manifold_rust::linalg::Vec3;
        use manifold_rust::manifold::Manifold;
        // 450 mm bar on a 250 mm bed: without paint the search cuts at the middle
        let bar = Manifold::cube(Vec3::new(40.0, 40.0, 450.0), false);
        let stl = cut::from_manifold(&bar).to_stl("bar");
        let base = Settings { bed_mm: Some([254.0, 254.0, 252.0]), ..Default::default() };
        let free = run("bar.stl", &stl, &base, &|| 0.0, &mut |_| {}).unwrap();
        let mid = free.report.cuts[0].plane;
        let zone = cut::Protect { center: [20.0, 40.0, mid.dist([0.0; 3]).abs().max(225.0)], radius: 15.0, weight: 10.0 };
        let s = Settings { protect: vec![zone.clone()], ..base };
        let out = run("bar.stl", &stl, &s, &|| 0.0, &mut |_| {}).unwrap();
        assert_eq!(out.report.parts.len(), 2);
        let c = out.report.cuts[0].plane;
        assert!(c.dist(zone.center).abs() >= 0.6 * zone.radius, "{c:?} vs {zone:?}");
        assert!(!out.report.warnings.iter().any(|w| w.contains("protected")), "{:?}", out.report.warnings);
    }

    #[test]
    fn search_follows_preferred_zone() {
        use manifold_rust::linalg::Vec3;
        use manifold_rust::manifold::Manifold;
        let bar = Manifold::cube(Vec3::new(40.0, 40.0, 450.0), false);
        let stl = cut::from_manifold(&bar).to_stl("bar");
        // bed allows the cut anywhere in [198, 252]; prefer 215 (off the middle)
        let zone = cut::Protect { center: [20.0, 40.0, 215.0], radius: 12.0, weight: -3.0 };
        let s = Settings { bed_mm: Some([254.0, 254.0, 252.0]), protect: vec![zone], ..Default::default() };
        let out = run("bar.stl", &stl, &s, &|| 0.0, &mut |_| {}).unwrap();
        assert_eq!(out.report.parts.len(), 2);
        let c = out.report.cuts[0].plane;
        assert!(c.dist([20.0, 40.0, 215.0]).abs() < 6.0, "{c:?}");
    }

    #[test]
    fn structure_term_protects_thin_stem() {
        use manifold_rust::linalg::Vec3;
        use manifold_rust::manifold::Manifold;
        // stem r 15 x 320 mm, cap r 110 on top; bed 250 high: one cut needed somewhere in z
        let stem = Manifold::cylinder(320.0, 15.0, 15.0, 48).translate(Vec3::new(110.0, 110.0, 0.0));
        let cap = Manifold::sphere(110.0, 96).scale(Vec3::new(1.0, 1.0, 0.6)).translate(Vec3::new(110.0, 110.0, 360.0));
        let m = stem.union(&cap);
        let stl = cut::from_manifold(&m).to_stl("mushroom");
        let run_with = |w: f64| {
            let mut s = Settings { bed_mm: Some([254.0, 254.0, 252.0]), ..Default::default() };
            s.search.w_structure = w;
            let out = run("m.stl", &stl, &s, &|| 0.0, &mut |_| {}).unwrap();
            let sr = out.report.search.unwrap();
            (sr.terms["structure"], out.report.cuts.iter().map(|c| c.plane.d).collect::<Vec<_>>())
        };
        let (free, cf) = run_with(0.0);
        let (held, ch) = run_with(1.0);
        println!("structure off: {free:.3} cuts {cf:?}; on: {held:.3} cuts {ch:?}");
        assert!(held < free - 0.1, "{free} -> {held}");
        assert!(ch.len() <= 3, "too many cuts to protect the stem: {ch:?}");
    }

    #[test]
    fn hollow_resin_parts() {
        use manifold_rust::manifold::Manifold;
        // 80 mm ball fits the bed: one closed hollow part, so drain and vent holes
        let ball = Manifold::sphere(40.0, 96);
        let stl = cut::from_manifold(&ball).to_stl("ball");
        let s = Settings { bed_mm: Some([200.0; 3]), hollow: Some(crate::hollow::HollowSettings::default()), ..Default::default() };
        let out = run("ball.stl", &stl, &s, &|| 0.0, &mut |_| {}).unwrap();
        let r = &out.report;
        assert_eq!(r.parts.len(), 1);
        assert_eq!(r.drain_holes.len(), 2, "{:?}", r.drain_holes);
        let solid = 4.0 / 3.0 * std::f64::consts::PI * 40f64.powi(3);
        assert!(r.parts[0].volume_mm3 < 0.25 * solid, "{} of {solid}", r.parts[0].volume_mm3);
        // 200 mm ball on a 120 mm bed: cut parts are open shells, no holes needed
        let big = Manifold::sphere(100.0, 96);
        let stl = cut::from_manifold(&big).to_stl("big");
        let s = Settings { bed_mm: Some([120.0; 3]), hollow: Some(crate::hollow::HollowSettings::default()), connectors: crate::connect::ConnSettings { kind: Kind::Lip, engrave: false, ..Default::default() }, ..Default::default() };
        let out = run("big.stl", &stl, &s, &|| 0.0, &mut |_| {}).unwrap();
        assert!(out.report.parts.len() > 1);
        assert!(out.report.drain_holes.is_empty(), "{:?}", out.report.drain_holes);
        for (n, b) in out.files.iter().filter(|(n, _)| n.ends_with(".stl") && n.starts_with("parts/")) {
            assert_eq!(load::load_stl(b).pinched_edges(), 0, "{n}");
        }
    }
}
