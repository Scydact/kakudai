//! kakudai command line.

use kakudai_core::connect::{Kind, Shape};
use kakudai_core::pipeline::{self, Settings};
use std::path::{Path, PathBuf};
use std::time::Instant;

const USAGE: &str = "kakudai: split a large model into printer-sized parts

usage:
  kakudai split MODEL [options]     split and write parts, plates, report
  kakudai printers [TEXT]           list printer presets (optionally filtered)

split options:
  -o, --out DIR        output folder (default: MODEL name + _parts)
  --size MM            target longest side in mm
  --units U            input unit: mm, cm, m, in, ft (default: file unit or mm)
  --up AXIS            which file axis points up: z (default), y, x, -z, -y, -x
  --scale F            scale factor after the unit conversion
  --printer NAME       printer preset (default: Bambu Lab P1S)
  --bed WxDxH          generic print volume in mm instead of a printer
  --margin MM          free border around parts on the bed (default 2)
  --settings FILE      read settings JSON (as written by a previous run)
  --connector K        dowel (separate pins, default), plug (printed pegs), lip (lap joint
                       for thin shells such as car bodies) or none
  --pin MM             fixed pin diameter (default: 5, 4, 3 or 1.75 per face)
  --peg-shape S        round (default), square or hex; size is across flats. Square
                       and hex pins print lying on a flat, holes get a corner on top
  --clearance MM       radial hole clearance (default 0.2)
  --no-engrave         do not engrave part names on cut faces
  --joint-infill PCT   project 3MF: infill percent in a zone around each cut
  --joint-walls N      project 3MF: wall loops in that zone
  --shell              thin shells (car bodies): lip joints, 100% infill and 4 walls at joints
  --hollow MM          resin: hollow to this wall thickness; closed cavities get drain and vent holes
  --drain MM           drain hole diameter with --hollow (default 3.5, 0 = none)
  --no-coupon          do not write the fit-test coupon
  --fast               axis cuts at even spacing (no search)
  --beam N             beam width of the cut search (default 4; 1 = greedy)
";

fn main() {
    if let Err(e) = real_main() {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}

fn num(v: Option<String>, what: &str) -> Result<f64, String> {
    v.ok_or(format!("{what} needs a value"))?.parse().map_err(|_| format!("{what}: not a number"))
}

fn real_main() -> Result<(), String> {
    let mut args = std::env::args().skip(1);
    match args.next().as_deref() {
        Some("split") => split(args),
        Some("printers") => {
            let q = args.next().unwrap_or_default().to_lowercase();
            for p in kakudai_core::printers::all() {
                if p.name.to_lowercase().contains(&q) {
                    let (b, _) = p.usable();
                    println!("{:<50} {:>4.0} x {:>4.0} x {:>4.0} mm", p.name, b[0], b[1], b[2]);
                }
            }
            Ok(())
        }
        _ => {
            print!("{USAGE}");
            Ok(())
        }
    }
}

fn split(mut args: impl Iterator<Item = String>) -> Result<(), String> {
    let mut s = Settings::default();
    let mut input: Option<PathBuf> = None;
    let mut out: Option<PathBuf> = None;
    while let Some(a) = args.next() {
        match a.as_str() {
            "-o" | "--out" => out = args.next().map(PathBuf::from),
            "--size" => s.size_mm = Some(num(args.next(), "--size")?),
            "--scale" => s.scale = Some(num(args.next(), "--scale")?),
            "--units" => s.units = args.next(),
            "--up" => s.up = args.next().ok_or("--up needs an axis")?,
            "--printer" => s.printer = args.next(),
            "--margin" => s.margin_mm = num(args.next(), "--margin")?,
            "--bed" => {
                let v = args.next().ok_or("--bed needs WxDxH")?;
                let p: Vec<f64> = v.split(['x', 'X']).filter_map(|x| x.parse().ok()).collect();
                if p.len() != 3 {
                    return Err("--bed needs WxDxH, e.g. 220x220x250".into());
                }
                s.bed_mm = Some([p[0], p[1], p[2]]);
            }
            "--settings" => {
                let f = args.next().ok_or("--settings needs a file")?;
                let t = std::fs::read_to_string(&f).map_err(|e| format!("{f}: {e}"))?;
                s = serde_json::from_str(&t).map_err(|e| format!("{f}: {e}"))?;
            }
            "--connector" => {
                s.connectors.kind = match args.next().as_deref() {
                    Some("dowel") => Kind::Dowel,
                    Some("plug") => Kind::Plug,
                    Some("lip") => Kind::Lip,
                    Some("none") => Kind::None,
                    _ => return Err("--connector needs dowel, plug or none".into()),
                }
            }
            "--peg-shape" => {
                s.connectors.shape = match args.next().as_deref() {
                    Some("round") => Shape::Round,
                    Some("square") => Shape::Square,
                    Some("hex") => Shape::Hex,
                    _ => return Err("--peg-shape needs round, square or hex".into()),
                }
            }
            "--pin" => s.connectors.diameter_mm = Some(num(args.next(), "--pin")?),
            "--clearance" => s.connectors.clearance_mm = num(args.next(), "--clearance")?,
            "--no-engrave" => s.connectors.engrave = false,
            "--joint-infill" => s.connectors.joint_infill_percent = Some(num(args.next(), "--joint-infill")? as u32),
            "--joint-walls" => s.connectors.joint_wall_loops = Some(num(args.next(), "--joint-walls")? as u32),
            "--hollow" => {
                let w = num(args.next(), "--hollow")?;
                s.hollow = Some(kakudai_core::hollow::HollowSettings { wall_mm: w, ..s.hollow.clone().unwrap_or_default() });
            }
            "--drain" => {
                let d = num(args.next(), "--drain")?;
                s.hollow = Some(kakudai_core::hollow::HollowSettings { drain_mm: d, ..s.hollow.clone().unwrap_or_default() });
            }
            "--shell" => {
                s.connectors.kind = Kind::Lip;
                s.connectors.joint_infill_percent = Some(100);
                s.connectors.joint_wall_loops = Some(4);
            }
            "--no-coupon" => s.connectors.coupon = false,
            "--fast" => s.search.mode = kakudai_core::search::Mode::Axis,
            "--beam" => s.search.beam_width = num(args.next(), "--beam")? as usize,
            x if x.starts_with('-') => return Err(format!("unknown option {x}")),
            x => input = Some(PathBuf::from(x)),
        }
    }
    let input = input.ok_or("no model given")?;
    let bytes = std::fs::read(&input).map_err(|e| format!("{}: {e}", input.display()))?;
    let out = out.unwrap_or_else(|| {
        let stem = input.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or("model".into());
        input.with_file_name(format!("{stem}_parts"))
    });
    let t0 = Instant::now();
    let now = || t0.elapsed().as_secs_f64() * 1000.0;
    let name = input.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let o = pipeline::run(&name, &bytes, &s, &now, &mut |l| eprintln!("{l}"))?;
    // drop kakudai outputs of an earlier run that this run did not write
    // (only our own file names: parts/Pnn.stl, plates/plate_nn.3mf, project*.3mf)
    let new: std::collections::HashSet<&str> = o.files.iter().map(|(r, _)| r.as_str()).collect();
    for (dir, pre, ext) in [("parts", "P", ".stl"), ("plates", "plate_", ".3mf"), ("", "project", ".3mf")] {
        if let Ok(rd) = std::fs::read_dir(out.join(dir)) {
            for e in rd.flatten() {
                let n = e.file_name().to_string_lossy().to_string();
                let rel = if dir.is_empty() { n.clone() } else { format!("{dir}/{n}") };
                if n.starts_with(pre) && n.ends_with(ext) && !new.contains(rel.as_str()) {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
    }
    for (rel, data) in &o.files {
        let p = out.join(Path::new(rel));
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d).map_err(|e| format!("{}: {e}", d.display()))?;
        }
        std::fs::write(&p, data).map_err(|e| format!("{}: {e}", p.display()))?;
    }
    let r = &o.report;
    eprintln!("\n{} parts on {} plates, {} cuts -> {}", r.parts.len(), r.plates, r.cuts.len(), out.display());
    for w in &r.warnings {
        eprintln!("warning: {w}");
    }
    eprintln!("total {:.0} ms", now());
    Ok(())
}
