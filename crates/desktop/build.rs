// Embed the web app (web/, built WASM included) into the executable.
// Run ./build_web.sh first; the models/ test link is skipped.
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

fn walk(root: &Path, dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let rel = p.strip_prefix(root).unwrap();
        if rel.starts_with("models") || p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.')) {
            continue;
        }
        if p.is_dir() {
            walk(root, &p, out);
        } else {
            out.push(p);
        }
    }
}

fn main() {
    let web = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../web").canonicalize().expect("web/ folder");
    println!("cargo:rerun-if-changed={}", web.display());
    let mut files = vec![];
    walk(&web, &web, &mut files);
    files.sort();
    if !files.iter().any(|f| f.to_string_lossy().contains("pkg-st")) {
        println!("cargo:warning=web/pkg-st is missing: run ./build_web.sh before building kakudai-desktop");
    }
    let out = Path::new(&std::env::var("OUT_DIR").unwrap()).join("assets.rs");
    let mut f = fs::File::create(out).unwrap();
    writeln!(f, "pub static ASSETS: &[(&str, &[u8])] = &[").unwrap();
    for p in &files {
        let rel = p.strip_prefix(&web).unwrap().to_string_lossy().replace('\\', "/");
        writeln!(f, "    ({:?}, include_bytes!({:?})),", rel, p.display().to_string()).unwrap();
        println!("cargo:rerun-if-changed={}", p.display());
    }
    writeln!(f, "];").unwrap();
}
