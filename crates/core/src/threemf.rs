// Copied from revit2print (https://github.com/Scydact/revit2print), AGPL-3.0-or-later.
//! 3MF export.
//!
//! * `plate_3mf`: one plate, plain 3MF core spec (any slicer: Orca, Bambu Studio,
//!   PrusaSlicer, Cura). Objects already placed on the bed.
//! * `project_3mf`: every plate in one file, in the Bambu Studio / OrcaSlicer
//!   project layout (production extension object files + Metadata/model_settings.config
//!   with one <plate> per bed). Plates sit on Orca's plate grid: pitch 1.2 x bed size,
//!   ceil(sqrt(n)) columns, rows towards -Y. Other slicers load it as one plate.
//!   Bambu Studio only applies the plates when the file has a project config
//!   (Metadata/project_settings.config); without one it loads every object onto
//!   plate 1. The config written here names the chosen printer's system presets:
//!   Orca and Bambu fill every other value from them. Only written for a real
//!   printer (printers.rs), never for a generic bed.

use crate::printers::Printer;
use crate::zip::ZipWriter;
use std::collections::HashMap;
use std::fmt::Write;

pub type Tri = [[f32; 3]; 3];

/// One piece placed on a plate. `tris` are in assembled model coordinates.
pub struct Obj<'a> {
    pub name: String,
    pub tris: &'a [Tri],
    /// piece min corner and size (mm) in assembled coordinates
    pub min: [f64; 3],
    pub size: [f64; 3],
    /// position of the piece's min corner on the bed (mm, margin included)
    pub x: f64,
    pub y: f64,
    pub rot: bool,
    /// 1-based plate number
    pub plate: usize,
    /// modifier volumes (same coordinates as `tris`) with per-volume print
    /// settings, project 3MF only (Bambu Studio / OrcaSlicer `modifier_part`)
    pub modifiers: Vec<Vec<Tri>>,
    pub modifier_settings: Vec<(String, String)>,
}

/// Indexed mesh in local coordinates (min corner at the origin, rotation applied).
fn local_mesh(o: &Obj) -> (Vec<[f32; 3]>, Vec<[u32; 3]>) {
    local_tris(o, o.tris)
}

/// Any triangles in the local coordinates of object `o`.
fn local_tris(o: &Obj, tris: &[Tri]) -> (Vec<[f32; 3]>, Vec<[u32; 3]>) {
    let mut map: HashMap<[u32; 3], u32> = HashMap::with_capacity(tris.len());
    let mut v: Vec<[f32; 3]> = vec![];
    let mut t: Vec<[u32; 3]> = Vec::with_capacity(tris.len());
    for tri in tris {
        let ids = tri.map(|p| {
            let q = [p[0] as f64 - o.min[0], p[1] as f64 - o.min[1], p[2] as f64 - o.min[2]];
            let q = if o.rot { [q[1], o.size[0] - q[0], q[2]] } else { q };
            let q = q.map(|x| x as f32);
            *map.entry(q.map(f32::to_bits)).or_insert_with(|| {
                v.push(q);
                (v.len() - 1) as u32
            })
        });
        if ids[0] != ids[1] && ids[1] != ids[2] && ids[2] != ids[0] {
            t.push(ids);
        }
    }
    (v, t)
}

fn mesh_xml(out: &mut String, v: &[[f32; 3]], t: &[[u32; 3]], indent: &str) {
    let _ = writeln!(out, "{indent}<mesh>\n{indent} <vertices>");
    for p in v {
        let _ = writeln!(out, "{indent}  <vertex x=\"{}\" y=\"{}\" z=\"{}\"/>", p[0], p[1], p[2]);
    }
    let _ = writeln!(out, "{indent} </vertices>\n{indent} <triangles>");
    for f in t {
        let _ = writeln!(out, "{indent}  <triangle v1=\"{}\" v2=\"{}\" v3=\"{}\"/>", f[0], f[1], f[2]);
    }
    let _ = writeln!(out, "{indent} </triangles>\n{indent}</mesh>");
}

fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

const CONTENT_TYPES: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<Types xmlns="http://schemas.openxmlformats.org/package/2006/content-types">
 <Default Extension="rels" ContentType="application/vnd.openxmlformats-package.relationships+xml"/>
 <Default Extension="model" ContentType="application/vnd.ms-package.3dmanufacturing-3dmodel+xml"/>
 <Default Extension="config" ContentType="text/xml"/>
</Types>
"#;

const ROOT_RELS: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships">
 <Relationship Target="/3D/3dmodel.model" Id="rel-1" Type="http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel"/>
</Relationships>
"#;

const LEVEL: u8 = 3;

/// One plate as a plain 3MF (core spec only).
pub fn plate_3mf(objs: &[Obj], title: &str) -> Vec<u8> {
    let mut m = String::new();
    m.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<model unit=\"millimeter\" xml:lang=\"en-US\" xmlns=\"http://schemas.microsoft.com/3dmanufacturing/core/2015/02\">\n");
    let _ = writeln!(m, " <metadata name=\"Title\">{}</metadata>\n <metadata name=\"Application\">kakudai</metadata>\n <resources>", esc(title));
    for (i, o) in objs.iter().enumerate() {
        let (v, t) = local_mesh(o);
        let _ = writeln!(m, "  <object id=\"{}\" name=\"{}\" type=\"model\">", i + 1, esc(&o.name));
        mesh_xml(&mut m, &v, &t, "   ");
        m.push_str("  </object>\n");
    }
    m.push_str(" </resources>\n <build>\n");
    for (i, o) in objs.iter().enumerate() {
        let _ = writeln!(m, "  <item objectid=\"{}\" transform=\"1 0 0 0 1 0 0 0 1 {} {} 0\"/>", i + 1, o.x as f32, o.y as f32);
    }
    m.push_str(" </build>\n</model>\n");
    let mut z = ZipWriter::default();
    z.add("[Content_Types].xml", CONTENT_TYPES.as_bytes());
    z.add("_rels/.rels", ROOT_RELS.as_bytes());
    z.add_deflated("3D/3dmodel.model", m.as_bytes(), LEVEL);
    z.finish()
}

fn uuid(kind: u32, i: usize) -> String {
    format!("{:08x}-{:04x}-4c03-9d28-80fed5dfa1dc", i, kind)
}

/// Orca/Bambu plate grid offset for 1-based plate `p` of `n`.
pub fn plate_offset(p: usize, n: usize, bed: [f64; 3]) -> (f64, f64) {
    let mut cols = (n as f64).sqrt() as usize;
    if cols * cols < n {
        cols += 1;
    }
    let cols = cols.max(1);
    let (r, c) = ((p - 1) / cols, (p - 1) % cols);
    (c as f64 * bed[0] * 1.2, -(r as f64) * bed[1] * 1.2)
}

fn jstr(s: &str) -> String {
    serde_json::to_string(s).unwrap()
}

/// Project config naming the printer's system presets. Orca and Bambu take every
/// value not listed in different_settings_to_system from those presets; the bed
/// keys are there for a slicer that lacks the preset.
fn project_config(p: &Printer) -> String {
    let fil = if p.filament.is_empty() { "Generic PLA @System" } else { &p.filament };
    let list = |v: &[String]| v.iter().map(|x| format!("\n        {}", jstr(x))).collect::<Vec<_>>().join(",");
    let [x0, y0, x1, y1] = p.area;
    let area: Vec<String> = if p.round { vec![] } else { [(x0, y0), (x1, y0), (x1, y1), (x0, y1)].iter().map(|(x, y)| format!("{}x{}", crate::g(*x), crate::g(*y))).collect() };
    let mut s = String::from("{\n    \"from\": \"project\",\n    \"name\": \"project_settings\",\n    \"printer_technology\": \"FFF\",\n");
    let _ = writeln!(s, "    \"printer_settings_id\": {},\n    \"printer_model\": {},\n    \"printer_variant\": {},", jstr(&p.name), jstr(&p.model), jstr(&p.variant));
    if !p.process.is_empty() {
        let _ = writeln!(s, "    \"print_settings_id\": {},", jstr(&p.process));
    }
    let _ = writeln!(s, "    \"filament_settings_id\": [{}\n    ],", list(&[fil.to_string()]));
    let _ = writeln!(s, "    \"nozzle_diameter\": [{}\n    ],", list(&p.nozzle));
    if !area.is_empty() {
        let _ = writeln!(s, "    \"printable_area\": [{}\n    ],", list(&area));
    }
    let _ = writeln!(s, "    \"printable_height\": {},", jstr(&crate::g(p.height)));
    s.push_str("    \"inherits_group\": [\n        \"\",\n        \"\",\n        \"\"\n    ],\n    \"different_settings_to_system\": [\n        \"\",\n        \"\",\n        \"\"\n    ]\n}\n");
    s
}

/// Most plates one project may hold: Bambu Studio 2.9 and OrcaSlicer 2.5 crash
/// opening a file with more (out-of-range plate index; tested).
pub const MAX_PLATES: usize = 36;

/// Plates 1..=n_plates (obj.plate) in one Bambu Studio / OrcaSlicer project
/// file, at most MAX_PLATES. `first` is the number shown for plate 1, so a
/// project split over several files keeps the plate numbers of plates/.
pub fn project_3mf(objs: &[Obj], n_plates: usize, first: usize, printer: &Printer, title: &str) -> Vec<u8> {
    debug_assert!(n_plates <= MAX_PLATES);
    let g = printer.grid();
    let bed = [g[0], g[1], printer.height];
    let mut z = ZipWriter::default();
    z.add("[Content_Types].xml", CONTENT_TYPES.as_bytes());
    z.add("_rels/.rels", ROOT_RELS.as_bytes());
    let ns = "xmlns=\"http://schemas.microsoft.com/3dmanufacturing/core/2015/02\" xmlns:BambuStudio=\"http://schemas.bambulab.com/package/2021\" xmlns:p=\"http://schemas.microsoft.com/3dmanufacturing/production/2015/06\" requiredextensions=\"p\"";
    let mut rels = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\n");
    let mut main = format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<model unit=\"millimeter\" xml:lang=\"en-US\" {ns}>\n");
    let _ = writeln!(main, " <metadata name=\"Application\">BambuStudio-02.00.00.00</metadata>\n <metadata name=\"BambuStudio:3mfVersion\">1</metadata>\n <metadata name=\"Title\">{}</metadata>\n <metadata name=\"Designer\">kakudai</metadata>\n <resources>", esc(title));
    let mut build = format!(" <build p:UUID=\"{}\">\n", uuid(0xb0, 0));
    let mut cfg = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<config>\n");
    let mut obj_ids = vec![];
    let mut next_id = 1usize;
    for (i, o) in objs.iter().enumerate() {
        let k = i + 1;
        // ids: the part mesh, then its modifier meshes, then the object holding them
        let mesh_id = next_id;
        let mod_ids: Vec<usize> = (0..o.modifiers.len()).map(|j| mesh_id + 1 + j).collect();
        let obj_id = mesh_id + 1 + o.modifiers.len();
        next_id = obj_id + 1;
        obj_ids.push(obj_id);
        let path = format!("3D/Objects/object_{k}.model");
        let (v, t) = local_mesh(o);
        let mut om = format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<model unit=\"millimeter\" xml:lang=\"en-US\" {ns}>\n <metadata name=\"BambuStudio:3mfVersion\">1</metadata>\n <resources>\n");
        let _ = writeln!(om, "  <object id=\"{mesh_id}\" p:UUID=\"{}\" type=\"model\">", uuid(0x81, mesh_id));
        mesh_xml(&mut om, &v, &t, "   ");
        om.push_str("  </object>\n");
        for (j, mt) in o.modifiers.iter().enumerate() {
            let (mv, mtr) = local_tris(o, mt);
            let _ = writeln!(om, "  <object id=\"{}\" p:UUID=\"{}\" type=\"model\">", mod_ids[j], uuid(0x81, mod_ids[j]));
            mesh_xml(&mut om, &mv, &mtr, "   ");
            om.push_str("  </object>\n");
        }
        om.push_str(" </resources>\n <build/>\n</model>\n");
        z.add_deflated(&path, om.as_bytes(), LEVEL);
        let _ = writeln!(rels, " <Relationship Target=\"/{path}\" Id=\"rel-{k}\" Type=\"http://schemas.microsoft.com/3dmanufacturing/2013/01/3dmodel\"/>");
        let _ = writeln!(main, "  <object id=\"{obj_id}\" p:UUID=\"{}\" type=\"model\">\n   <components>", uuid(0x61, k));
        for cid in std::iter::once(mesh_id).chain(mod_ids.iter().copied()) {
            let _ = writeln!(main, "    <component p:path=\"/{path}\" objectid=\"{cid}\" p:UUID=\"{}\" transform=\"1 0 0 0 1 0 0 0 1 0 0 0\"/>", uuid(0xb2, cid));
        }
        main.push_str("   </components>\n  </object>\n");
        let (ox, oy) = plate_offset(o.plate, n_plates, bed);
        let _ = writeln!(build, "  <item objectid=\"{obj_id}\" p:UUID=\"{}\" transform=\"1 0 0 0 1 0 0 0 1 {} {} 0\" printable=\"1\"/>", uuid(0xb1, k), (ox + o.x) as f32, (oy + o.y) as f32);
        let name = esc(&o.name);
        let _ = writeln!(cfg, "  <object id=\"{obj_id}\">\n    <metadata key=\"name\" value=\"{name}\"/>\n    <metadata key=\"extruder\" value=\"1\"/>\n    <part id=\"{mesh_id}\" subtype=\"normal_part\">\n      <metadata key=\"name\" value=\"{name}\"/>\n      <metadata key=\"matrix\" value=\"1 0 0 0 0 1 0 0 0 0 1 0 0 0 0 1\"/>\n    </part>");
        for (j, mid) in mod_ids.iter().enumerate() {
            let _ = writeln!(cfg, "    <part id=\"{mid}\" subtype=\"modifier_part\">\n      <metadata key=\"name\" value=\"{name} joint {}\"/>\n      <metadata key=\"matrix\" value=\"1 0 0 0 0 1 0 0 0 0 1 0 0 0 0 1\"/>", j + 1);
            for (key, val) in &o.modifier_settings {
                let _ = writeln!(cfg, "      <metadata key=\"{}\" value=\"{}\"/>", esc(key), esc(val));
            }
            cfg.push_str("    </part>\n");
        }
        cfg.push_str("  </object>\n");
    }
    for p in 1..=n_plates {
        let _ = writeln!(cfg, "  <plate>\n    <metadata key=\"plater_id\" value=\"{p}\"/>\n    <metadata key=\"plater_name\" value=\"Plate {}\"/>\n    <metadata key=\"locked\" value=\"false\"/>", first + p - 1);
        for (i, o) in objs.iter().enumerate() {
            if o.plate == p {
                let _ = writeln!(cfg, "    <model_instance>\n      <metadata key=\"object_id\" value=\"{}\"/>\n      <metadata key=\"instance_id\" value=\"0\"/>\n    </model_instance>", obj_ids[i]);
            }
        }
        cfg.push_str("  </plate>\n");
    }
    cfg.push_str("</config>\n");
    rels.push_str("</Relationships>\n");
    main.push_str(" </resources>\n");
    main.push_str(&build);
    main.push_str(" </build>\n</model>\n");
    z.add("3D/_rels/3dmodel.model.rels", rels.as_bytes());
    z.add_deflated("3D/3dmodel.model", main.as_bytes(), LEVEL);
    z.add_deflated("Metadata/model_settings.config", cfg.as_bytes(), LEVEL);
    z.add_deflated("Metadata/project_settings.config", project_config(printer).as_bytes(), LEVEL);
    z.finish()
}

#[cfg(test)]
mod tests {
    #[test]
    fn grid_matches_orca() {
        // Orca, 200 mm bed, 3 plates: (0,0), (240,0), (0,-240)
        let b = [200.0, 200.0, 100.0];
        assert_eq!(super::plate_offset(1, 3, b), (0.0, 0.0));
        assert_eq!(super::plate_offset(2, 3, b), (240.0, 0.0));
        assert_eq!(super::plate_offset(3, 3, b), (0.0, -240.0));
    }
    #[test]
    fn project_config_names_printer_presets() {
        let tris = [[[0f32, 0.0, 0.0], [1.0, 0.0, 0.0], [0.0, 1.0, 0.0]]];
        let o = super::Obj { name: "P01".into(), tris: &tris, min: [0.0; 3], size: [1.0, 1.0, 0.0], x: 5.0, y: 5.0, rot: false, plate: 1, modifiers: vec![], modifier_settings: vec![] };
        let p = crate::printers::find("Bambu Lab P1S").unwrap();
        let c: serde_json::Value = serde_json::from_str(&super::project_config(p)).unwrap();
        assert_eq!(c["printer_settings_id"], "Bambu Lab P1S 0.4 nozzle");
        assert_eq!(c["print_settings_id"], "0.20mm Standard @BBL X1C");
        assert_eq!(c["printable_area"][2], "256x256");
        let z = super::project_3mf(std::slice::from_ref(&o), 1, 1, p, "t");
        let n = b"Metadata/project_settings.config";
        assert!(z.windows(n.len()).any(|w| w == n));
    }
}
