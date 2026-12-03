//! kakudai desktop: serves the web app (embedded in this executable) on
//! 127.0.0.1 and opens it in the default browser. Splitting runs natively,
//! multithreaded and without the 4 GB WebAssembly memory limit; the page
//! switches to this API when it gets a `token` in its URL.
//!
//! API (header `X-Kakudai-Token` required):
//!   GET  /api/info                -> {native, threads, printers, defaults, defaultPrinter}
//!   POST /api/load   (X-Name)     -> mesh blob (model preview)
//!   POST /api/example?which=      -> mesh blob
//!   POST /api/split  (settings)   -> mesh blob (report + assembled parts)
//!   GET  /api/log?from=N          -> JSON array of log lines from N
//!   GET  /api/zip?root=NAME       -> ZIP of all outputs
//! The console window stays open on purpose: it shows the address, and closing
//! it quits the app.
//! Mesh blob: u32 LE JSON length, JSON, then per mesh u32 vertex floats,
//! u32 index count, f32 positions, u32 indices.

use kakudai_core::pipeline::{self, Output, Settings};
use kakudai_core::Mesh;
use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hasher};
use std::sync::{Arc, Mutex};
use std::time::Instant;
use tiny_http::{Header, Method, Request, Response, Server};

include!(concat!(env!("OUT_DIR"), "/assets.rs"));

#[derive(Default)]
struct State {
    model: Option<(String, Vec<u8>)>,
    out: Option<Output>,
    log: Vec<String>,
}

fn token() -> String {
    let mut s = String::new();
    for _ in 0..2 {
        let mut h = RandomState::new().build_hasher();
        h.write_u128(std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos());
        h.write_u32(std::process::id());
        s.push_str(&format!("{:016x}", h.finish()));
    }
    s
}

fn header(k: &str, v: &str) -> Header {
    Header::from_bytes(k.as_bytes(), v.as_bytes()).unwrap()
}

fn mime(path: &str) -> &'static str {
    match path.rsplit('.').next().unwrap_or("") {
        "html" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript",
        "css" => "text/css",
        "wasm" => "application/wasm",
        "json" => "application/json",
        "png" => "image/png",
        "svg" => "image/svg+xml",
        _ => "application/octet-stream",
    }
}

fn respond(req: Request, status: u16, ctype: &str, body: Vec<u8>) {
    let r = Response::from_data(body)
        .with_status_code(status)
        .with_header(header("Content-Type", ctype))
        // cross-origin isolation, as tools/serve.py (the page also works without threads)
        .with_header(header("Cross-Origin-Opener-Policy", "same-origin"))
        .with_header(header("Cross-Origin-Embedder-Policy", "require-corp"))
        .with_header(header("Cross-Origin-Resource-Policy", "same-origin"))
        .with_header(header("Cache-Control", "no-store"));
    let _ = req.respond(r);
}

fn mesh_blob(json: &serde_json::Value, meshes: &[&Mesh]) -> Vec<u8> {
    let j = serde_json::to_vec(json).unwrap();
    let mut b = Vec::with_capacity(j.len() + 4 + meshes.iter().map(|m| 8 + 12 * m.v.len() + 12 * m.t.len()).sum::<usize>());
    b.extend_from_slice(&(j.len() as u32).to_le_bytes());
    b.extend_from_slice(&j);
    for m in meshes {
        b.extend_from_slice(&((m.v.len() * 3) as u32).to_le_bytes());
        b.extend_from_slice(&((m.t.len() * 3) as u32).to_le_bytes());
        for p in &m.v {
            for x in p {
                b.extend_from_slice(&x.to_le_bytes());
            }
        }
        for t in &m.t {
            for i in t {
                b.extend_from_slice(&i.to_le_bytes());
            }
        }
    }
    b
}

fn query(url: &str, key: &str) -> Option<String> {
    let q = url.split_once('?')?.1;
    q.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=')?;
        (k == key).then(|| v.replace("%20", " ").replace('+', " "))
    })
}

fn load_blob(state: &Arc<Mutex<State>>, name: String, bytes: Vec<u8>) -> Result<Vec<u8>, String> {
    let l = kakudai_core::load::load(&name, &bytes)?;
    let info = serde_json::json!({
        "format": l.format, "triangles": l.mesh.t.len(), "vertices": l.mesh.v.len(),
        "size": l.mesh.size(), "min": l.mesh.bounds().0, "unit_mm": l.unit_mm, "name": name,
    });
    let blob = mesh_blob(&info, &[&l.mesh]);
    let mut st = state.lock().unwrap();
    st.model = Some((name, bytes));
    st.out = None;
    Ok(blob)
}

fn api(req: Request, state: &Arc<Mutex<State>>, tok: &str) {
    let ok = req.headers().iter().any(|h| h.field.equiv("X-Kakudai-Token") && h.value.as_str() == tok);
    if !ok {
        return respond(req, 403, "text/plain", b"bad token".to_vec());
    }
    let url = req.url().to_string();
    let path = url.split('?').next().unwrap_or("").to_string();
    let mut req = req;
    let mut body = vec![];
    let _ = req.as_reader().read_to_end(&mut body);
    match (req.method(), path.as_str()) {
        (Method::Get, "/api/info") => {
            let printers: Vec<serde_json::Value> = kakudai_core::printers::all()
                .iter()
                .map(|p| serde_json::json!({ "name": p.name, "model": p.model, "vendor": p.vendor, "bed": p.usable().0 }))
                .collect();
            let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1);
            let j = serde_json::json!({ "native": true, "threads": threads, "printers": printers, "defaults": Settings::default(), "defaultPrinter": pipeline::DEFAULT_PRINTER });
            respond(req, 200, "application/json", serde_json::to_vec(&j).unwrap());
        }
        (Method::Post, "/api/load") => {
            let name = req.headers().iter().find(|h| h.field.equiv("X-Name")).map(|h| h.value.to_string()).unwrap_or_else(|| "model.stl".into());
            match load_blob(state, name, body) {
                Ok(b) => respond(req, 200, "application/octet-stream", b),
                Err(e) => respond(req, 400, "text/plain", e.into_bytes()),
            }
        }
        (Method::Post, "/api/example") => {
            let which = query(&url, "which").unwrap_or_default();
            let (name, bytes) = match which.as_str() {
                "figure" => ("figure.stl", kakudai_core::example::example_stl()),
                "car" => ("car_shell.stl", kakudai_core::cut::from_manifold(&kakudai_core::example::car_shell(2.0)).to_stl("kakudai car shell example")),
                _ => ("spot.stl", kakudai_core::example::spot_stl()),
            };
            match load_blob(state, name.into(), bytes) {
                Ok(b) => respond(req, 200, "application/octet-stream", b),
                Err(e) => respond(req, 400, "text/plain", e.into_bytes()),
            }
        }
        (Method::Post, "/api/split") => {
            let settings: Settings = match serde_json::from_slice(&body) {
                Ok(s) => s,
                Err(e) => return respond(req, 400, "text/plain", format!("settings: {e}").into_bytes()),
            };
            let model = state.lock().unwrap().model.clone();
            let Some((name, bytes)) = model else {
                return respond(req, 400, "text/plain", b"no model loaded".to_vec());
            };
            state.lock().unwrap().log.clear();
            let t0 = Instant::now();
            let now = || t0.elapsed().as_secs_f64() * 1000.0;
            let st2 = state.clone();
            let mut say = move |l: String| st2.lock().unwrap().log.push(l);
            match pipeline::run(&name, &bytes, &settings, &now, &mut say) {
                Ok(o) => {
                    let j = serde_json::json!({ "report": o.report, "files": o.files.iter().map(|f| &f.0).collect::<Vec<_>>(), "seconds": t0.elapsed().as_secs_f64() });
                    let blob = mesh_blob(&j, &o.assembled.iter().collect::<Vec<_>>());
                    state.lock().unwrap().out = Some(o);
                    respond(req, 200, "application/octet-stream", blob);
                }
                Err(e) => respond(req, 400, "text/plain", e.into_bytes()),
            }
        }
        (Method::Get, "/api/log") => {
            let from: usize = query(&url, "from").and_then(|s| s.parse().ok()).unwrap_or(0);
            let lines: Vec<String> = state.lock().unwrap().log.iter().skip(from).cloned().collect();
            respond(req, 200, "application/json", serde_json::to_vec(&lines).unwrap());
        }
        (Method::Get, "/api/zip") => {
            let root = query(&url, "root").unwrap_or_else(|| "kakudai_parts".into());
            let st = state.lock().unwrap();
            let Some(o) = &st.out else {
                drop(st);
                return respond(req, 400, "text/plain", b"nothing split yet".to_vec());
            };
            let mut z = kakudai_core::zip::ZipWriter::default();
            for (p, b) in &o.files {
                let n = format!("{root}/{p}");
                if p.ends_with(".3mf") { z.add(&n, b) } else { z.add_deflated(&n, b, 3) }
            }
            let data = z.finish();
            drop(st);
            respond(req, 200, "application/zip", data);
        }
        _ => respond(req, 404, "text/plain", b"not found".to_vec()),
    }
}

fn main() {
    let server = Server::http("127.0.0.1:0").expect("start the local server");
    let port = server.server_addr().to_ip().map(|a| a.port()).unwrap_or(0);
    let tok = token();
    let url = format!("http://127.0.0.1:{port}/?token={tok}");
    println!("kakudai desktop: {url}\n(keep this window open while you use the app; close it to quit)");
    if webbrowser::open(&url).is_err() {
        println!("open the address above in your browser");
    }
    let state = Arc::new(Mutex::new(State::default()));
    for req in server.incoming_requests() {
        let path = req.url().split('?').next().unwrap_or("/").to_string();
        if path.starts_with("/api/") {
            // one thread per call, so the log can be polled during a split
            let (st, t) = (state.clone(), tok.clone());
            std::thread::spawn(move || api(req, &st, &t));
            continue;
        }
        let rel = if path == "/" { "index.html".to_string() } else { path.trim_start_matches('/').to_string() };
        match ASSETS.iter().find(|(p, _)| *p == rel) {
            Some((p, data)) => respond(req, 200, mime(p), data.to_vec()),
            None => respond(req, 404, "text/plain", b"not found".to_vec()),
        }
    }
}
