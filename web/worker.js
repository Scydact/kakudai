// kakudai worker: runs the WASM pipeline off the main thread.
// Messages in:  {cmd: "init"} | {cmd: "load", name, bytes} | {cmd: "split", settings} | {cmd: "zip", root}
// Messages out: {ready, printers, defaults, defaultPrinter} | {loaded, info, positions, indices}
//               | {log} | {done, report, parts: [{positions, indices}]} | {zip} | {error}

import init, * as k from "./pkg/kakudai_wasm.js";

let job = null;
let model = null; // {name, bytes}

const post = (m, t) => self.postMessage(m, t || []);

self.onmessage = async (ev) => {
  const p = ev.data;
  try {
    if (!job) {
      await init();
      job = new k.Job();
    }
    if (p.cmd === "init") {
      post({ ready: true, printers: JSON.parse(k.printers_json()), defaults: JSON.parse(k.default_settings()), defaultPrinter: k.default_printer() });
    } else if (p.cmd === "load" || p.cmd === "example") {
      const name = p.cmd === "example" ? "example.stl" : p.name;
      const bytes = p.cmd === "example" ? k.example_stl() : new Uint8Array(p.bytes);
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
