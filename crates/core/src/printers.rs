// Copied from revit2print (https://github.com/Scydact/revit2print), AGPL-3.0-or-later.
//! Real printers, taken from OrcaSlicer's profiles (rust/tools/gen_printers.py
//! writes printers.json). A printer gives the bed size and the system preset
//! names that the all-plates project 3MF refers to.

use serde_json::Value;
use std::sync::OnceLock;

pub struct Printer {
    pub vendor: String,
    /// Orca/Bambu machine preset name, e.g. "Bambu Lab P1S 0.4 nozzle"
    pub name: String,
    pub model: String,
    /// printable_area bounding box [x0, y0, x1, y1] in bed coordinates
    pub area: [f64; 4],
    pub round: bool,
    pub height: f64,
    /// bed_exclude_area bounding box (e.g. the Bambu cutter corner)
    pub exclude: Option<[f64; 4]>,
    pub nozzle: Vec<String>,
    pub variant: String,
    pub process: String,
    pub filament: String,
}

impl Printer {
    /// Usable rectangle for the pieces: (bed W x D x H, origin x, y in bed
    /// coordinates). Round beds use the inscribed square; an excluded zone
    /// removes the strip along the bed edge that costs the least area.
    pub fn usable(&self) -> ([f64; 3], [f64; 2]) {
        let [mut x0, mut y0, mut x1, mut y1] = self.area;
        if self.round {
            let (cx, cy) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
            let s = (x1 - x0).min(y1 - y0) / std::f64::consts::SQRT_2 / 2.0;
            (x0, y0, x1, y1) = (cx - s, cy - s, cx + s, cy + s);
        }
        if let Some([ex0, ey0, ex1, ey1]) = self.exclude {
            let overlaps = ex0 < x1 && ex1 > x0 && ey0 < y1 && ey1 > y0;
            if overlaps {
                let c = [[ex1.max(x0), y0, x1, y1], [x0, y0, ex0.min(x1), y1], [x0, ey1.max(y0), x1, y1], [x0, y0, x1, ey0.min(y1)]];
                let best = c.iter().max_by(|a, b| ((a[2] - a[0]) * (a[3] - a[1])).partial_cmp(&((b[2] - b[0]) * (b[3] - b[1]))).unwrap()).unwrap();
                [x0, y0, x1, y1] = *best;
            }
        }
        ([x1 - x0, y1 - y0, self.height], [x0, y0])
    }

    /// Size of the full printable area, used for the slicer's plate grid.
    pub fn grid(&self) -> [f64; 2] {
        [self.area[2] - self.area[0], self.area[3] - self.area[1]]
    }
}

fn f(v: &Value) -> f64 {
    v.as_f64().unwrap_or(0.0)
}

pub fn all() -> &'static [Printer] {
    static P: OnceLock<Vec<Printer>> = OnceLock::new();
    P.get_or_init(|| {
        let v: Vec<Value> = serde_json::from_str(include_str!("printers.json")).expect("printers.json");
        v.iter()
            .map(|r| {
                let s = |k: &str| r[k].as_str().unwrap_or("").to_string();
                let a = |k: &str| -> Vec<f64> { r[k].as_array().map(|x| x.iter().map(f).collect()).unwrap_or_default() };
                let area = a("area");
                let ex = a("ex");
                Printer {
                    vendor: s("v"),
                    name: s("n"),
                    model: s("m"),
                    area: [area[0], area[1], area[2], area[3]],
                    round: r["c"].as_i64() == Some(1),
                    height: f(&r["h"]),
                    exclude: (ex.len() == 4).then(|| [ex[0], ex[1], ex[2], ex[3]]),
                    nozzle: r["nz"].as_array().map(|x| x.iter().filter_map(|s| s.as_str().map(String::from)).collect()).unwrap_or_default(),
                    variant: s("var"),
                    process: s("p"),
                    filament: s("f"),
                }
            })
            .collect()
    })
}

/// Find a printer by preset name or model name (case-insensitive), or by a
/// text that matches exactly one of them.
pub fn find(q: &str) -> Result<&'static Printer, String> {
    let ql = q.trim().to_lowercase();
    let all = all();
    if let Some(p) = all.iter().find(|p| p.name.to_lowercase() == ql || p.model.to_lowercase() == ql) {
        return Ok(p);
    }
    let hits: Vec<&Printer> = all.iter().filter(|p| p.name.to_lowercase().contains(&ql) || p.model.to_lowercase().contains(&ql)).collect();
    match hits.len() {
        1 => Ok(hits[0]),
        0 => Err(format!("printer '{q}' not found (kakudai printers shows them)")),
        _ => Err(format!("printer '{q}' matches {} printers, e.g. {}; be more specific", hits.len(),
            hits.iter().take(4).map(|p| p.model.as_str()).collect::<Vec<_>>().join(", "))),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn p1s_excludes_cutter_corner() {
        let p = super::find("Bambu Lab P1S").unwrap();
        assert_eq!(p.name, "Bambu Lab P1S 0.4 nozzle");
        // 18 x 28 mm corner: dropping the 18 mm strip keeps more area
        assert_eq!(p.usable(), ([238.0, 256.0, 250.0], [18.0, 0.0]));
        let d = super::find("FLSun Q5").unwrap();
        let (b, o) = d.usable();
        assert!((b[0] - 141.42).abs() < 0.01 && (o[0] + 70.71).abs() < 0.01);
        assert!(super::all().len() > 300);
    }
}
