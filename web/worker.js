// kakudai worker: runs the WASM pipeline off the main thread.
// Messages in:  {cmd: "init"} | {cmd: "load", name, bytes} | {cmd: "split", settings} | {cmd: "zip", root}
// Messages out: {ready, printers, defaults, defaultPrinter} | {loaded, info, positions, indices}
//               | {log} | {done, report, parts: [{positions, indices}]} | {zip} | {error}

// Threaded build when the page is cross-origin isolated (SharedArrayBuffer), else single thread.
let k = null;
let mode = "";
async function load() {
  const mt = self.crossOriginIsolated;
  try {
    k = await import(mt ? "./pkg-mt/kakudai_wasm.js" : "./pkg-st/kakudai_wasm.js");
    await k.default();
    if (mt) await k.initThreadPool(navigator.hardwareConcurrency);
  } catch (e) {
    if (!mt) throw e;
    // threads failed (old browser): fall back to the single-thread build
    k = await import("./pkg-st/kakudai_wasm.js");
    await k.default();
  }
  mode = k.threads() > 1 ? `${k.threads()} threads` : "single thread";
}

let job = null;
let model = null; // {name, bytes}

const post = (m, t) => self.postMessage(m, t || []);

// ---- native backend: kakudai-desktop serves the page with ?token=... ----
let native = null; // {token}
async function api(path, opts = {}) {
  const r = await fetch(path, { ...opts, headers: { ...(opts.headers || {}), "X-Kakudai-Token": native.token } });
  if (!r.ok) throw new Error(await r.text());
  return r;
}
function parseBlob(buf) {
  const dv = new DataView(buf);
  const jl = dv.getUint32(0, true);
  const json = JSON.parse(new TextDecoder().decode(new Uint8Array(buf, 4, jl)));
  let o = 4 + jl;
  const meshes = [];
  while (o < buf.byteLength) {
    const np = dv.getUint32(o, true), ni = dv.getUint32(o + 4, true);
    o += 8;
    const positions = new Float32Array(buf.slice(o, o + 4 * np));
    o += 4 * np;
    const indices = new Uint32Array(buf.slice(o, o + 4 * ni));
    o += 4 * ni;
    meshes.push({ positions, indices });
  }
  return { json, meshes };
}
async function nativeMessage(p) {
  if (p.cmd === "init") {
    const info = await (await api("/api/info")).json();
    post({ ready: true, mode: `native, ${info.threads} threads`, printers: info.printers, defaults: info.defaults, defaultPrinter: info.defaultPrinter });
  } else if (p.cmd === "load" || p.cmd === "example") {
    const r = p.cmd === "example"
      ? await api(`/api/example?which=${encodeURIComponent(p.which || "spot")}`, { method: "POST" })
      : await api("/api/load", { method: "POST", headers: { "X-Name": p.name }, body: p.bytes });
    const { json, meshes } = parseBlob(await r.arrayBuffer());
    const m = meshes[0];
    post({ loaded: true, name: json.name, info: json, positions: m.positions, indices: m.indices }, [m.positions.buffer, m.indices.buffer]);
  } else if (p.cmd === "split") {
    let seen = 0, running = true;
    const poll = (async () => {
      while (running) {
        await new Promise((r) => setTimeout(r, 300));
        try {
          const lines = await (await api(`/api/log?from=${seen}`)).json();
          seen += lines.length;
          for (const l of lines) post({ log: l });
        } catch (_) {}
      }
    })();
    try {
      const r = await api("/api/split", { method: "POST", body: JSON.stringify(p.settings) });
      const { json, meshes } = parseBlob(await r.arrayBuffer());
      running = false;
      await poll;
      post({ done: true, report: json.report, parts: meshes, files: json.files, seconds: json.seconds }, meshes.flatMap((m) => [m.positions.buffer, m.indices.buffer]));
    } finally {
      running = false;
    }
  } else if (p.cmd === "zip") {
    const zip = new Uint8Array(await (await api(`/api/zip?root=${encodeURIComponent(p.root)}`)).arrayBuffer());
    post({ zip }, [zip.buffer]);
  }
}

self.onmessage = async (ev) => {
  const p = ev.data;
  if (p.cmd === "init" && p.token) native = { token: p.token };
  if (native) {
    try {
      await nativeMessage(p);
    } catch (e) {
      post({ error: String((e && e.message) || e) });
    }
    return;
  }
  try {
    if (!job) {
      await load();
      job = new k.Job();
    }
    if (p.cmd === "init") {
      post({ ready: true, mode, printers: JSON.parse(k.printers_json()), defaults: JSON.parse(k.default_settings()), defaultPrinter: k.default_printer() });
    } else if (p.cmd === "load" || p.cmd === "example") {
      const name = p.cmd === "example" ? ({ figure: "figure.stl", car: "car_shell.stl" }[p.which] || "spot.stl") : p.name;
      const bytes = p.cmd === "example" ? k.example_stl(p.which || "spot") : new Uint8Array(p.bytes);
      const info = JSON.parse(job.load(name, bytes));
      model = { name, bytes };
      const positions = job.model_positions();
      const indices = job.model_indices();
      post({ loaded: true, name, info, positions, indices }, [positions.buffer, indices.buffer]);
    } else if (p.cmd === "split") {
      if (!model) throw new Error("no model loaded");
      const t0 = performance.now();
      const report = JSON.parse(job.run(model.name, model.bytes, JSON.stringify(p.settings), (l) => post({ log: l })));
      const parts = [];
      const transfer = [];
      for (let i = 0; i < job.part_count(); i++) {
        const positions = job.part_positions(i);
        const indices = job.part_indices(i);
        parts.push({ positions, indices });
        transfer.push(positions.buffer, indices.buffer);
      }
      post({ done: true, report, parts, files: job.files(), seconds: (performance.now() - t0) / 1000 }, transfer);
    } else if (p.cmd === "zip") {
      const zip = job.zip(p.root);
      post({ zip }, [zip.buffer]);
    } else if (p.cmd === "file") {
      const data = job.file(p.path);
      post({ file: p.path, data }, [data.buffer]);
    }
  } catch (e) {
    post({ error: String((e && e.message) || e) });
  }
};
