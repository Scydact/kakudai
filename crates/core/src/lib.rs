//! kakudai core: load, repair, scale and split statue-like models into
//! printer-bed-sized parts; write parts STL, plates 3MF and reports.

pub mod bvh;
pub mod connect;
pub mod cut;
pub mod example;
pub mod hollow;
pub mod load;
pub mod mesh;
pub mod pack;
pub mod pipeline;
pub mod printers;
pub mod repair;
pub mod search;
pub mod stl;
pub mod threemf;
pub mod zip;

pub use mesh::Mesh;

/// Python "%.{prec}g" formatting (from revit2print).
pub fn fmt_g(x: f64, prec: usize) -> String {
    if x == 0.0 || !x.is_finite() {
        return format!("{x}");
    }
    let e = format!("{:.*e}", prec - 1, x);
    let (mant, exp) = e.split_once('e').unwrap();
    let exp: i32 = exp.parse().unwrap();
    let strip = |s: &str| if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').to_string() } else { s.to_string() };
    if exp < -4 || exp >= prec as i32 {
        format!("{}e{}{:02}", strip(mant), if exp < 0 { '-' } else { '+' }, exp.abs())
    } else {
        strip(&format!("{:.*}", (prec as i32 - 1 - exp).max(0) as usize, x))
    }
}

/// Short number text: up to 6 decimals, trailing zeros dropped (from revit2print `render::g`).
pub fn g(x: f64) -> String {
    let s = format!("{:.6}", x);
    s.trim_end_matches('0').trim_end_matches('.').to_string()
}
