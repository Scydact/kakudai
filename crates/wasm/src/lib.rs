//! WASM wrapper for kakudai, driven from a Web Worker:
//!   job = new Job(); report_json = job.run(name, bytes, settings_json, log_fn);
//!   job.zip(root) -> bytes; job.file(path) -> bytes;
//!   job.part_positions(i) / job.part_indices(i): assembled part meshes for the preview.

use kakudai_core::pipeline::{self, Output, Settings};
use kakudai_core::zip::ZipWriter;
use wasm_bindgen::prelude::*;

#[cfg(feature = "threads")]
pub use wasm_bindgen_rayon::init_thread_pool;

/// Worker threads available to the pipeline (1 in the single-thread build).
#[wasm_bindgen]
pub fn threads() -> usize {
    #[cfg(feature = "threads")]
    {
        rayon::current_num_threads()
    }
    #[cfg(not(feature = "threads"))]
    {
        1
    }
}

/// Printer presets for the picker: [{name, model, vendor, bed: [w, d, h]}].
#[wasm_bindgen]
pub fn printers_json() -> String {
    let v: Vec<serde_json::Value> = kakudai_core::printers::all()
        .iter()
        .map(|p| {
            let (b, _) = p.usable();
            serde_json::json!({ "name": p.name, "model": p.model, "vendor": p.vendor, "bed": b })
        })
        .collect();
    serde_json::to_string(&v).unwrap()
}

#[wasm_bindgen]
pub fn default_settings() -> String {
    serde_json::to_string(&Settings::default()).unwrap()
}

#[wasm_bindgen]
pub fn default_printer() -> String {
    pipeline::DEFAULT_PRINTER.to_string()
}

/// Built-in example models (binary STL): "spot" (Keenan Crane's Spot, public
/// domain) or "figure" (generated).
#[wasm_bindgen]
pub fn example_stl(which: &str) -> Vec<u8> {
    match which {
        "figure" => kakudai_core::example::example_stl(),
        "car" => kakudai_core::cut::from_manifold(&kakudai_core::example::car_shell(2.0)).to_stl("kakudai car shell example"),
        _ => kakudai_core::example::spot_stl(),
    }
}

#[wasm_bindgen]
#[derive(Default)]
pub struct Job {
    out: Option<Output>,
    model: Option<kakudai_core::Mesh>,
}

#[wasm_bindgen]
impl Job {
    #[wasm_bindgen(constructor)]
    pub fn new() -> Job {
        Job::default()
    }

    /// Load a model for preview (no repair, file units). Returns JSON
    /// {format, triangles, vertices, size, unit_mm}.
    pub fn load(&mut self, name: &str, bytes: &[u8]) -> Result<String, JsError> {
        let l = kakudai_core::load::load(name, bytes).map_err(|e| JsError::new(&e))?;
        let info = serde_json::json!({
            "format": l.format,
            "triangles": l.mesh.t.len(),
            "vertices": l.mesh.v.len(),
            "size": l.mesh.size(),
            "min": l.mesh.bounds().0,
            "unit_mm": l.unit_mm,
        });
        self.model = Some(l.mesh);
        Ok(info.to_string())
    }

    pub fn model_positions(&self) -> Vec<f32> {
        self.model.as_ref().map(|m| m.v.iter().flat_map(|p| p.iter().copied()).collect()).unwrap_or_default()
    }

    pub fn model_indices(&self) -> Vec<u32> {
        self.model.as_ref().map(|m| m.t.iter().flat_map(|t| t.iter().copied()).collect()).unwrap_or_default()
    }

    /// Run the whole pipeline. `settings` is the Settings JSON (missing keys
    /// take defaults). `log` gets one string per step. Returns the report JSON.
    pub fn run(&mut self, name: &str, bytes: &[u8], settings: &str, log: &js_sys::Function) -> Result<String, JsError> {
        self.out = None;
        let s: Settings = serde_json::from_str(settings).map_err(|e| JsError::new(&format!("settings: {e}")))?;
        let now = || js_sys::Date::now();
        let mut say = |l: String| {
            let _ = log.call1(&JsValue::NULL, &JsValue::from_str(&l));
        };
        let o = pipeline::run(name, bytes, &s, &now, &mut say).map_err(|e| JsError::new(&e))?;
        let r = serde_json::to_string(&o.report).unwrap();
        self.out = Some(o);
        Ok(r)
    }

    /// Output file names.
    pub fn files(&self) -> Vec<String> {
        self.out.as_ref().map(|o| o.files.iter().map(|f| f.0.clone()).collect()).unwrap_or_default()
    }

    pub fn file(&self, path: &str) -> Vec<u8> {
        self.out.as_ref().and_then(|o| o.files.iter().find(|f| f.0 == path)).map(|f| f.1.clone()).unwrap_or_default()
    }

    /// All outputs in one ZIP under the folder `root`.
    pub fn zip(&self, root: &str) -> Vec<u8> {
        let mut z = ZipWriter::default();
        if let Some(o) = &self.out {
            for (p, b) in &o.files {
                let name = format!("{root}/{p}");
                if p.ends_with(".3mf") {
                    z.add(&name, b); // already compressed
                } else {
                    z.add_deflated(&name, b, 3);
                }
            }
        }
        z.finish()
    }

    pub fn part_count(&self) -> usize {
        self.out.as_ref().map(|o| o.assembled.len()).unwrap_or(0)
    }

    /// Vertex positions (x, y, z, ...) of part `i` in assembled position, mm.
    pub fn part_positions(&self, i: usize) -> Vec<f32> {
        self.out.as_ref().and_then(|o| o.assembled.get(i)).map(|m| m.v.iter().flat_map(|p| p.iter().copied()).collect()).unwrap_or_default()
    }

    pub fn part_indices(&self, i: usize) -> Vec<u32> {
        self.out.as_ref().and_then(|o| o.assembled.get(i)).map(|m| m.t.iter().flat_map(|t| t.iter().copied()).collect()).unwrap_or_default()
    }

    /// Free the outputs (keeps the object).
    pub fn clear(&mut self) {
        self.out = None;
    }
}
