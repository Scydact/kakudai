// Screenshot the web app in headless Chrome with software WebGL (SwiftShader).
//   node tools/shot.mjs URL OUT.png [SCRIPT.js]
// SCRIPT is evaluated in the page (may await) before the screenshot.
// Uses a throwaway profile; needs google-chrome on PATH (or CHROME=path).
import { spawn } from "node:child_process";
import { mkdtempSync, writeFileSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

const [url, out, scriptFile] = process.argv.slice(2);
const port = 9300 + Math.floor(Math.random() * 500);
const prof = mkdtempSync(join(tmpdir(), "kakudai-shot-"));
const chrome = spawn(process.env.CHROME || "google-chrome", [
  "--headless=new", `--remote-debugging-port=${port}`, `--user-data-dir=${prof}`,
  "--use-angle=swiftshader", "--enable-unsafe-swiftshader", "--ignore-gpu-blocklist",
  "--window-size=1500,950", "--no-first-run", "--no-default-browser-check", "about:blank",
], { stdio: "ignore" });

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
let targets = null;
for (let i = 0; i < 50 && !targets; i++) {
  await sleep(200);
  try { targets = await (await fetch(`http://127.0.0.1:${port}/json/list`)).json(); } catch (_) {}
}
const page = targets.find((t) => t.type === "page");
const ws = new WebSocket(page.webSocketDebuggerUrl);
await new Promise((r) => (ws.onopen = r));
let id = 0;
const waiting = new Map();
ws.onmessage = (m) => {
  const d = JSON.parse(m.data);
  if (d.id && waiting.has(d.id)) { waiting.get(d.id)(d); waiting.delete(d.id); }
  if (d.method === "Runtime.consoleAPICalled" && process.env.SHOW_CONSOLE) console.log("console:", d.params.args.map((a) => a.value).join(" "));
  if (d.method === "Runtime.exceptionThrown") console.log("exception:", d.params.exceptionDetails.text, d.params.exceptionDetails.exception?.description || "");
};
const send = (method, params = {}) => new Promise((r) => { const i = ++id; waiting.set(i, r); ws.send(JSON.stringify({ id: i, method, params })); });
try {
  await send("Runtime.enable");
  await send("Page.enable");
  await send("Page.navigate", { url });
  await sleep(2500);
  if (scriptFile) {
    const r = await send("Runtime.evaluate", { expression: `(async () => { ${readFileSync(scriptFile, "utf8")} })()`, awaitPromise: true, returnByValue: true });
    console.log("script:", JSON.stringify(r.result?.result?.value ?? r.result?.exceptionDetails?.exception?.description ?? r));
  }
  await sleep(800);
  const s = await send("Page.captureScreenshot", { format: "png" });
  writeFileSync(out, Buffer.from(s.result.data, "base64"));
  console.log("saved", out);
} finally {
  ws.close();
  chrome.kill();
  await sleep(300);
  rmSync(prof, { recursive: true, force: true });
}
