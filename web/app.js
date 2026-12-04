// kakudai browser app: settings, 3D preview (three.js), WASM pipeline in a worker.

import * as THREE from "three";
import { OrbitControls } from "three/addons/controls/OrbitControls.js";
import { toCreasedNormals } from "three/addons/utils/BufferGeometryUtils.js";
import { RoomEnvironment } from "three/addons/environments/RoomEnvironment.js";
import { TransformControls } from "three/addons/controls/TransformControls.js";
import { makeViewCube } from "./viewcube.js";

const $ = (id) => document.getElementById(id);
const COLORS = [0xe65a46, 0x468cdc, 0x5ab45a, 0xdcaa32, 0xa064c8, 0x3cbebe, 0xf082aa, 0x826e50, 0x78a028, 0x5a5aaa];

// ---------- state ----------
let printers = [];
let defaults = null;
let defaultPrinter = "Bambu Lab P1S";
let loaded = null; // {name, info}
let result = null; // {report, files}
let busy = false;

// ---------- worker ----------
const worker = new Worker("worker.js", { type: "module" });
const pending = [];
worker.onmessage = (ev) => {
  const m = ev.data;
  if (m.log) return log(m.log);
  if (m.error) {
    setBusy(false);
    status("Error: " + m.error, true);
    log("error: " + m.error);
    return;
  }
  if (m.ready) return onReady(m);
  if (m.loaded) return onLoaded(m);
  if (m.done) return onDone(m);
  if (m.zip) return onZip(m.zip);
};
worker.onerror = (e) => {
  setBusy(false);
  status("Worker failed to start: " + (e.message || e), true);
};
// kakudai-desktop opens the page with ?token=...: the worker then uses the native pipeline
worker.postMessage({ cmd: "init", token: new URLSearchParams(location.search).get("token") });

function onReady(m) {
  printers = m.printers;
  defaults = m.defaults;
  defaultPrinter = m.defaultPrinter;
  const dl = $("printers");
  for (const p of printers) {
    const o = document.createElement("option");
    o.value = p.name;
    dl.appendChild(o);
  }
  $("printer").placeholder = defaultPrinter;
  restoreSettings();
  showWeights();
  updateBedInfo();
  status(`Ready (${m.mode}). Drop an STL, OBJ, PLY or 3MF anywhere, or open one.`);
  log(`WASM: ${m.mode}`);
  const q = new URLSearchParams(location.search).get("model");
  if (q) loadUrl(q);
  else loadExample("spot"); // something to look at on the first visit
}

// ---------- UI helpers ----------
function status(s, err) {
  const e = $("status");
  e.textContent = s;
  e.style.color = err ? "var(--warn)" : "";
}
function log(s) {
  const e = $("log");
  e.textContent += s + "\n";
  e.scrollTop = e.scrollHeight;
  if (busy) $("busytext").textContent = s;
}
function setBusy(b, text) {
  busy = b;
  $("busy").hidden = !b;
  if (text) $("busytext").textContent = text;
  $("split").disabled = b || !loaded;
  $("download").disabled = b || !result;
  if (b) { $("resplit").disabled = true; $("resetcuts").disabled = true; }
  $("open").disabled = b;
  $("example").disabled = b;
}
const fmt = (x, d = 0) => Number(x).toFixed(d);

// ---------- settings ----------
const WEIGHTS = ["w_part", "w_seam", "w_symmetry", "w_connector", "w_small", "w_structure"];
const FIELDS = [...WEIGHTS, "size", "scalepct", "up", "units", "printer", "custombed", "bedw", "bedd", "bedh", "margin", "mode", "beam", "kind", "pegshape", "pin", "clearance", "shell", "jinfill", "jwalls", "engrave", "coupon", "hollow", "wall", "drain"];
function saveSettings() {
  const o = {};
  for (const f of FIELDS) {
    const e = $(f);
    o[f] = e.type === "checkbox" ? e.checked : e.value;
  }
  try { localStorage.setItem("kakudai.settings", JSON.stringify(o)); } catch (_) {}
}
function restoreSettings() {
  let o = null;
  try { o = JSON.parse(localStorage.getItem("kakudai.settings") || "null"); } catch (_) {}
  if (o) {
    for (const f of FIELDS) {
      if (!(f in o)) continue;
      const e = $(f);
      if (e.type === "checkbox") e.checked = o[f];
      else e.value = o[f];
    }
  }
  $("bedrow").hidden = !$("custombed").checked;
}
// search weights: show values, reset to the Rust defaults
function showWeights() {
  for (const w of WEIGHTS) $(w).nextElementSibling.textContent = (+$(w).value).toFixed(2);
}
for (const w of WEIGHTS) $(w).addEventListener("input", showWeights);
$("resetweights").addEventListener("click", () => {
  for (const w of WEIGHTS) $(w).value = defaults.search[w];
  showWeights();
  saveSettings();
});

// hollow walls are too thin for pins: switch to lips
$("hollow").addEventListener("change", () => {
  if ($("hollow").checked && $("kind").value === "dowel") $("kind").value = "lip";
  saveSettings();
});

// thin-shell preset: lips, and 100% infill with 4 walls around the joints
$("shell").addEventListener("change", () => {
  if ($("shell").checked) {
    $("kind").value = "lip";
    $("jinfill").value = 100;
    $("jwalls").value = 4;
  } else {
    if ($("kind").value === "lip") $("kind").value = "dowel";
    $("jinfill").value = "";
    $("jwalls").value = "";
  }
  saveSettings();
});
$("size").addEventListener("input", () => { if ($("size").value) $("scalepct").value = ""; });
$("scalepct").addEventListener("input", () => { if ($("scalepct").value) $("size").value = ""; });
for (const f of FIELDS) {
  $(f).addEventListener("change", () => {
    $("bedrow").hidden = !$("custombed").checked;
    saveSettings();
    updateBedInfo();
    if (loaded && !result) showModel();
  });
}

function currentBed() {
  if ($("custombed").checked) return { name: null, bed: [+$("bedw").value, +$("bedd").value, +$("bedh").value] };
  const q = ($("printer").value || defaultPrinter).trim().toLowerCase();
  const p = printers.find((p) => p.name.toLowerCase() === q || p.model.toLowerCase() === q)
    || printers.filter((p) => p.name.toLowerCase().includes(q) || p.model.toLowerCase().includes(q))[0];
  return p ? { name: p.name, bed: p.bed } : null;
}
function updateBedInfo() {
  const b = currentBed();
  $("bedinfo").textContent = b ? `${b.name ? b.name + ": " : ""}${fmt(b.bed[0])} x ${fmt(b.bed[1])} x ${fmt(b.bed[2])} mm usable` : "Printer not found";
  drawBed();
}

function settingsJson() {
  const s = JSON.parse(JSON.stringify(defaults));
  const size = parseFloat($("size").value);
  s.size_mm = size > 0 ? size : null;
  const pct = parseFloat($("scalepct").value);
  s.scale = !(size > 0) && pct > 0 ? pct / 100 : null;
  s.units = $("units").value || null;
  s.up = $("up").value || "z";
  s.protect = paint.map((p) => ({ center: p.c, radius: p.r, weight: p.w }));
  if ($("custombed").checked) {
    s.bed_mm = [+$("bedw").value, +$("bedd").value, +$("bedh").value];
    s.printer = null;
  } else {
    s.bed_mm = null;
    s.printer = $("printer").value.trim() || null;
  }
  s.margin_mm = parseFloat($("margin").value) || 0;
  s.search.mode = $("mode").value;
  s.search.beam_width = Math.max(1, parseInt($("beam").value) || 4);
  for (const w of WEIGHTS) s.search[w] = parseFloat($(w).value);
  s.connectors.kind = $("kind").value;
  s.connectors.shape = $("pegshape").value || "round";
  s.connectors.diameter_mm = $("pin").value ? parseFloat($("pin").value) : null;
  s.connectors.clearance_mm = parseFloat($("clearance").value) || 0;
  s.connectors.engrave = $("engrave").checked;
  s.connectors.coupon = $("coupon").checked;
  const ji = parseInt($("jinfill").value), jw = parseInt($("jwalls").value);
  s.connectors.joint_infill_percent = ji >= 0 ? ji : null;
  s.connectors.joint_wall_loops = jw > 0 ? jw : null;
  s.hollow = $("hollow").checked ? { wall_mm: parseFloat($("wall").value) || 2.5, voxel_mm: null, drain_mm: parseFloat($("drain").value) || 0, vent: true } : null;
  return s;
}

// ---------- viewer ----------
const holder = $("canvas");
let renderer = null;
try {
  renderer = new THREE.WebGLRenderer({ antialias: true });
  renderer.setPixelRatio(window.devicePixelRatio);
  renderer.toneMapping = THREE.ACESFilmicToneMapping;
  holder.appendChild(renderer.domElement);
} catch (e) {
  holder.innerHTML = '<div class="nogl">The 3D preview needs WebGL, which this browser has turned off. Splitting and downloads still work.</div>';
}
const scene = new THREE.Scene();
const camera = new THREE.PerspectiveCamera(40, 1, 1, 100000);
camera.up.set(0, 0, 1);
camera.position.set(600, -900, 600);
const controls = renderer ? new OrbitControls(camera, renderer.domElement) : { update() {}, target: new THREE.Vector3() };
controls.enableDamping = true;
// soft studio lighting from an environment map, plus a key light from the camera
if (renderer) scene.environment = new THREE.PMREMGenerator(renderer).fromScene(new RoomEnvironment(), 0.04).texture;
scene.add(new THREE.HemisphereLight(0xffffff, 0x667080, 0.4));
const sun = new THREE.DirectionalLight(0xffffff, 1.1);
camera.add(sun);
sun.position.set(0.3, 0.6, 1);
scene.add(camera);

const groups = {};
for (const g of ["model", "parts", "pins", "planes", "bed", "paint"]) {
  groups[g] = new THREE.Group();
  scene.add(groups[g]);
}
let partMeshes = []; // {mesh, center, below?}
let modelBox = new THREE.Box3(new THREE.Vector3(0, 0, 0), new THREE.Vector3(200, 200, 200));

function themeColors() {
  const dark = matchMedia("(prefers-color-scheme: dark)").matches;
  return { bg: dark ? 0x20252d : 0xe9ecf1, bed: dark ? 0x6d7b90 : 0x8a94a6 };
}
function resize() {
  if (!renderer) return;
  const w = holder.clientWidth, h = holder.clientHeight;
  renderer.setSize(w, h);
  camera.aspect = w / Math.max(h, 1);
  camera.updateProjectionMatrix();
}
new ResizeObserver(resize).observe(holder);
const frameHooks = []; // per-frame updates of tools defined further down
function loop() {
  if (!renderer) return;
  requestAnimationFrame(loop);
  if (!viewCube || !viewCube.busy()) controls.update();
  renderer.setClearColor(themeColors().bg);
  renderer.render(scene, camera);
  for (const f of frameHooks) f();
  if (viewCube) viewCube.render();
}
const viewCube = renderer ? makeViewCube(renderer, camera, controls, holder, () => matchMedia("(prefers-color-scheme: dark)").matches) : null;
resize();
loop();

function clearGroup(g) {
  for (const c of [...g.children]) {
    g.remove(c);
    c.traverse((o) => {
      if (o.geometry) o.geometry.dispose();
      if (o.material) o.material.dispose();
    });
  }
}
function frame() {
  const s = new THREE.Sphere();
  modelBox.getBoundingSphere(s);
  const r = Math.max(s.radius, 10);
  const dir = new THREE.Vector3(0.55, -0.85, 0.55).normalize();
  camera.position.copy(s.center).addScaledVector(dir, r * 2.8);
  camera.near = r / 100;
  camera.far = r * 100;
  camera.updateProjectionMatrix();
  controls.target.copy(s.center);
  controls.update();
}
// Smooth shading, but split normals at edges sharper than 35 degrees (cut faces,
// creases); plain vertex normals smear dark bands across those edges.
function meshFrom(positions, indices, color) {
  const g = new THREE.BufferGeometry();
  g.setAttribute("position", new THREE.BufferAttribute(positions, 3));
  g.setIndex(new THREE.BufferAttribute(indices, 1));
  const cg = toCreasedNormals(g, (35 * Math.PI) / 180);
  g.dispose();
  const m = new THREE.MeshStandardMaterial({ color, roughness: 0.55, metalness: 0.0 });
  return new THREE.Mesh(cg, m);
}

// model before splitting, scaled like the pipeline does
let rawModel = null;
function modelScale() {
  if (!loaded) return 1;
  const info = loaded.info;
  const longest = Math.max(...info.size);
  const size = parseFloat($("size").value);
  if (size > 0) return size / longest;
  const unit = { mm: 1, cm: 10, m: 1000, in: 25.4, ft: 304.8 }[$("units").value] || info.unit_mm || 1;
  const pct = parseFloat($("scalepct").value);
  return unit * (pct > 0 ? pct / 100 : 1);
}
// same axis turns as Mesh::set_up in the Rust core
const UP = {
  z: (x, y, z) => [x, y, z], y: (x, y, z) => [x, -z, y], x: (x, y, z) => [-z, y, x],
  "-z": (x, y, z) => [x, -y, -z], "-y": (x, y, z) => [x, z, -y], "-x": (x, y, z) => [z, y, -x],
};
let modelKey = "";
function showModel() {
  if (!rawModel) return;
  const s = modelScale();
  const up = $("up").value || "z";
  const key = `${up}|${s}`;
  if (key === modelKey && groups.model.children.length) return;
  if (modelKey && key !== modelKey && paint.length) clearPaint("Painted areas were cleared because the size or orientation changed.");
  modelKey = key;
  clearGroup(groups.model);
  // turn, scale, move the min corner to the origin: what the pipeline does
  const src = rawModel.positions;
  const pos = new Float32Array(src.length);
  const f = UP[up] || UP.z;
  const mn = [Infinity, Infinity, Infinity], mx = [-Infinity, -Infinity, -Infinity];
  for (let i = 0; i < src.length; i += 3) {
    const q = f(src[i], src[i + 1], src[i + 2]);
    for (let k = 0; k < 3; k++) {
      pos[i + k] = q[k] * s;
      mn[k] = Math.min(mn[k], pos[i + k]);
      mx[k] = Math.max(mx[k], pos[i + k]);
    }
  }
  for (let i = 0; i < pos.length; i += 3) for (let k = 0; k < 3; k++) pos[i + k] -= mn[k];
  groups.model.add(meshFrom(pos, rawModel.indices, 0xb9c0cc));
  const size = [0, 1, 2].map((k) => mx[k] - mn[k]);
  modelBox = new THREE.Box3(new THREE.Vector3(0, 0, 0), new THREE.Vector3(...size));
  // scale relative to the file at its unit, so "Longest side" shows its percent too
  const unit = { mm: 1, cm: 10, m: 1000, in: 25.4, ft: 304.8 }[$("units").value] || loaded.info.unit_mm || 1;
  const pct = (s / unit) * 100;
  $("modelinfo").textContent = `${loaded.info.triangles.toLocaleString()} triangles, ${fmt(size[0])} x ${fmt(size[1])} x ${fmt(size[2])} mm` + (Math.abs(pct - 100) > 0.05 ? ` (${fmt(pct, pct < 10 ? 2 : 1)}% of the file)` : "");
  drawBed();
}

function drawBed() {
  clearGroup(groups.bed);
  const b = currentBed();
  if (!b || !$("showbed").checked) return;
  const [w, d, h] = b.bed;
  const geo = new THREE.EdgesGeometry(new THREE.BoxGeometry(w, d, h));
  const line = new THREE.LineSegments(geo, new THREE.LineBasicMaterial({ color: themeColors().bed, transparent: true, opacity: 0.7 }));
  // beside the model, on the same floor
  const off = modelBox.max.x + 40;
  line.position.set(off + w / 2, d / 2, h / 2);
  groups.bed.add(line);
  const plate = new THREE.Mesh(new THREE.PlaneGeometry(w, d), new THREE.MeshBasicMaterial({ color: themeColors().bed, transparent: true, opacity: 0.18, side: THREE.DoubleSide }));
  plate.position.set(off + w / 2, d / 2, 0);
  groups.bed.add(plate);
}
$("showbed").addEventListener("change", drawBed);

function showParts(parts, report) {
  clearGroup(groups.model);
  clearGroup(groups.parts);
  selected = -1;
  selBox.visible = false;
  clearGroup(groups.pins);
  clearGroup(groups.planes);
  partMeshes = [];
  modelBox = new THREE.Box3();
  parts.forEach((p, i) => {
    const mesh = meshFrom(p.positions, p.indices, COLORS[i % COLORS.length]);
    mesh.geometry.computeBoundingBox();
    modelBox.union(mesh.geometry.boundingBox);
    const center = new THREE.Vector3();
    mesh.geometry.boundingBox.getCenter(center);
    mesh.userData.index = i;
    groups.parts.add(mesh);
    partMeshes.push({ mesh, center });
  });
  const mc = new THREE.Vector3();
  modelBox.getCenter(mc);
  for (const pm of partMeshes) pm.dir = pm.center.clone().sub(mc);
  // node id -> part index
  const nodeIdx = new Map(report.parts.map((p, i) => [p.node, i]));
  // connectors
  const pinMat = new THREE.MeshStandardMaterial({ color: 0xf2f2f2, roughness: 0.4, emissive: 0x222222 });
  for (const c of report.connectors) {
    if (c.kind === "lip") continue; // lips are part of the meshes
    const cut = report.cuts[c.cut - 1];
    const n = new THREE.Vector3(...cut.plane.n);
    const len = c.length_mm;
    // round, or square / hex with the size across flats and a corner along vertex_dir
    const sides = { square: 4, hex: 6 }[c.shape] || 0;
    const rc = sides ? c.diameter_mm / 2 / Math.cos(Math.PI / sides) : c.diameter_mm / 2;
    const geo = new THREE.CylinderGeometry(rc, rc, len, sides || 20);
    if (sides) geo.computeVertexNormals();
    const pin = new THREE.Mesh(sides ? toCreasedNormals(geo, 0.5) : geo, pinMat);
    if (sides) {
      // CylinderGeometry puts its first corner on local +Z
      const vz = new THREE.Vector3(...c.vertex_dir).normalize();
      pin.quaternion.setFromRotationMatrix(new THREE.Matrix4().makeBasis(new THREE.Vector3().crossVectors(n, vz), n, vz));
    } else pin.quaternion.setFromUnitVectors(new THREE.Vector3(0, 1, 0), n);
    const at = new THREE.Vector3(...c.at);
    // dowels are centred on the plane, plugs stand on it
    pin.userData.base = c.kind === "plug" ? at.clone().addScaledVector(n, len / 2) : at;
    pin.userData.parts = [nodeIdx.get(c.below), nodeIdx.get(c.above)];
    groups.pins.add(pin);
  }
  // cut planes
  const size = new THREE.Vector3();
  modelBox.getSize(size);
  const r = size.length() * 0.35;
  for (const cut of report.cuts) {
    const n = new THREE.Vector3(...cut.plane.n);
    // pivot: the cut's connectors' centre, else the model centre projected on the plane
    const cons = report.connectors.filter((c) => c.cut === cut.index);
    const piv = cons.length ? cons.reduce((a, c) => a.add(new THREE.Vector3(...c.at)), new THREE.Vector3()).multiplyScalar(1 / cons.length) : mc.clone();
    const p = piv.clone().addScaledVector(n, cut.plane.d - n.dot(piv));
    const pl = new THREE.Mesh(new THREE.PlaneGeometry(r * 2, r * 2), new THREE.MeshBasicMaterial({ color: 0x2f6fde, transparent: true, opacity: 0.18, side: THREE.DoubleSide, depthWrite: false }));
    pl.quaternion.setFromUnitVectors(new THREE.Vector3(0, 0, 1), n);
    pl.position.copy(p);
    pl.userData = { n0: n.clone(), p0: p.clone() };
    groups.planes.add(pl);
  }
  applyExplode();
  applyToggles();
  drawBed();
}

function applyExplode() {
  const k = +$("explode").value;
  for (const pm of partMeshes) pm.mesh.position.copy(pm.dir).multiplyScalar(k * 0.8);
  if (selected >= 0) updateSelBox();
  for (const pin of groups.pins.children) {
    const [a, b] = pin.userData.parts;
    const off = new THREE.Vector3();
    let n = 0;
    for (const i of [a, b]) {
      if (i !== undefined && partMeshes[i]) {
        off.add(partMeshes[i].mesh.position);
        n++;
      }
    }
    if (n) off.multiplyScalar(1 / n);
    pin.position.copy(pin.userData.base).add(off);
  }
}
function applyToggles() {
  groups.pins.visible = $("showpins").checked;
  groups.planes.visible = ($("showplanes").checked || editing >= 0) && +$("explode").value === 0;
}
$("explode").addEventListener("input", () => { applyExplode(); applyToggles(); });
$("showpins").addEventListener("change", applyToggles);
$("showplanes").addEventListener("change", applyToggles);
$("fit").addEventListener("click", frame);

let selected = -1;
// Selected part: solid with a soft glow of its own colour and an outline box.
// Others: ghosts. A depth-only pass first, so each ghost shows only its nearest
// surface (no inner faces bleeding through). Changing `transparent` needs a
// shader recompile (three.js forces alpha to 1 on opaque materials).
const selBox = new THREE.Box3Helper(new THREE.Box3(), 0x2f6fde);
selBox.visible = false;
groups.parts.parent.add(selBox);
const ghostDepth = new THREE.MeshBasicMaterial({ colorWrite: false, transparent: true });
function setGhost(pm, ghost) {
  const m = pm.mesh.material;
  if (m.transparent !== ghost) m.needsUpdate = true;
  m.transparent = ghost;
  m.opacity = ghost ? 0.14 : 1;
  m.depthWrite = !ghost;
  pm.mesh.renderOrder = ghost ? 2 : 0;
  if (ghost && !pm.depth) {
    pm.depth = new THREE.Mesh(pm.mesh.geometry, ghostDepth);
    pm.depth.renderOrder = 1;
    pm.depth.raycast = () => {};
    pm.mesh.add(pm.depth);
  }
  if (pm.depth) pm.depth.visible = ghost;
}
function updateSelBox() {
  const pm = partMeshes[selected];
  selBox.visible = !!pm;
  if (pm) selBox.box.setFromObject(pm.mesh, true).expandByScalar(1);
}
function select(i) {
  selected = selected === i ? -1 : i;
  partMeshes.forEach((pm, j) => {
    setGhost(pm, selected >= 0 && j !== selected);
    const m = pm.mesh.material;
    m.emissive.set(j === selected ? m.color : 0x000000);
    m.emissiveIntensity = j === selected ? 0.3 : 0;
  });
  updateSelBox();
  document.querySelectorAll("#parts tr").forEach((tr, j) => tr.classList.toggle("sel", j === selected));
  $("addcut").disabled = !result || selected < 0 || busy;
  $("addcut").textContent = selected >= 0 && result ? `Add a cut to ${result.report.parts[selected].name}` : "Add a cut (select a part)";
}
// click a part in the view
const ray = new THREE.Raycaster();
let downAt = null;
renderer?.domElement.addEventListener("pointerdown", (e) => { downAt = [e.clientX, e.clientY]; });
renderer?.domElement.addEventListener("pointerup", (e) => {
  if (brushOn || measureOn || !downAt || Math.hypot(e.clientX - downAt[0], e.clientY - downAt[1]) > 4) return;
  const r = renderer.domElement.getBoundingClientRect();
  ray.setFromCamera(new THREE.Vector2(((e.clientX - r.left) / r.width) * 2 - 1, -((e.clientY - r.top) / r.height) * 2 + 1), camera);
  const hit = ray.intersectObjects(groups.parts.children)[0];
  if (hit) select(hit.object.userData.index);
  else if (selected >= 0) select(selected); // empty space: clear the selection
});

// ---------- cut editor ----------
// One entry per cut (suggested ones first, then cuts added here):
// {n0, p0: base plane (normal, pivot), off: mm along the normal, a, b: tilt degrees
//  about the base plane's two in-plane axes, deleted, isNew, partNode, label}
// The plane mesh with the same index in groups.planes shows the current plane.
let cutsState = [];
let editing = -1;
const RAD_SNAP = Math.PI / 180; // 1 degree steps
const tcontrols = renderer ? new TransformControls(camera, renderer.domElement) : null;
if (tcontrols) {
  tcontrols.setSpace("local");
  tcontrols.setSize(0.8);
  tcontrols.setTranslationSnap(0.5);
  tcontrols.setRotationSnap(RAD_SNAP);
  tcontrols.addEventListener("dragging-changed", (e) => { controls.enabled = !e.value; });
  tcontrols.addEventListener("objectChange", () => { if (editing >= 0) fromMesh(editing); });
  scene.add(tcontrols);
}
const RAD = Math.PI / 180;
function frameOf(n) {
  const r = Math.abs(n.x) < 0.9 ? new THREE.Vector3(1, 0, 0) : new THREE.Vector3(0, 1, 0);
  const u = r.clone().sub(n.clone().multiplyScalar(r.dot(n))).normalize();
  const v = new THREE.Vector3().crossVectors(n, u);
  return [u, v];
}
function editedPlane(k) {
  const st = cutsState[k];
  const [u, v] = frameOf(st.n0);
  const n = st.n0.clone().addScaledVector(u, Math.tan(st.a * RAD)).addScaledVector(v, Math.tan(st.b * RAD)).normalize();
  const d = n.dot(st.p0) + st.off;
  return { n, d, p: st.p0.clone().addScaledVector(n, st.off) };
}
function toMesh(k) {
  const pl = groups.planes.children[k];
  const { n, p } = editedPlane(k);
  pl.quaternion.setFromUnitVectors(new THREE.Vector3(0, 0, 1), n);
  pl.position.copy(p);
}
// the drag handle moved the plane: back to (off, a, b)
function fromMesh(k) {
  const st = cutsState[k];
  const pl = groups.planes.children[k];
  const n = new THREE.Vector3(0, 0, 1).applyQuaternion(pl.quaternion).normalize();
  const [u, v] = frameOf(st.n0);
  const c = n.dot(st.n0);
  if (c < 0.2) return; // tilted too far: ignore
  st.a = Math.atan(n.dot(u) / c) / RAD;
  st.b = Math.atan(n.dot(v) / c) / RAD;
  st.off = n.dot(pl.position) - n.dot(st.p0);
  syncCard(k);
}
function isEdited(st) {
  return st.isNew || st.deleted || Math.abs(st.off) > 1e-6 || Math.abs(st.a) > 1e-6 || Math.abs(st.b) > 1e-6;
}
function planeMesh(n, p) {
  const size = new THREE.Vector3();
  modelBox.getSize(size);
  const r = size.length() * 0.35;
  const pl = new THREE.Mesh(new THREE.PlaneGeometry(r * 2, r * 2), new THREE.MeshBasicMaterial({ color: 0x2f6fde, transparent: true, opacity: 0.18, side: THREE.DoubleSide, depthWrite: false }));
  pl.quaternion.setFromUnitVectors(new THREE.Vector3(0, 0, 1), n);
  pl.position.copy(p);
  return pl;
}
function cardHtml(st) {
  return `<div class="head"><span class="title">${st.label}</span><span class="state"></span>
      <span class="tools"><button class="ghost small" data-m="translate" title="Drag the plane along its normal in the view">Move</button><button class="ghost small" data-m="rotate" title="Tilt the plane in the view">Tilt</button><button class="ghost small del" title="Remove this cut (and the cuts made after it inside its parts)">✕</button></span></div>
      <label><span>Move</span><input type="range" min="-60" max="60" step="0.5" value="0" data-k="off"><output>0 mm</output></label>
      <label><span>Tilt A</span><input type="range" min="-30" max="30" step="1" value="0" data-k="a"><output>0°</output></label>
      <label><span>Tilt B</span><input type="range" min="-30" max="30" step="1" value="0" data-k="b"><output>0°</output></label>`;
}
function syncCard(k) {
  const st = cutsState[k];
  const div = $("cuts").children[k];
  if (!div) return;
  for (const inp of div.querySelectorAll("input")) {
    const key = inp.dataset.k;
    const val = st[key];
    if (val < +inp.min) inp.min = Math.floor(val);
    if (val > +inp.max) inp.max = Math.ceil(val);
    inp.value = val;
    inp.nextElementSibling.textContent = key === "off" ? `${fmt(val, 1)} mm` : `${fmt(val, 0)}°`;
  }
  refreshStates();
}
// cuts removed with a deleted ancestor
function removedSet() {
  const rep = result.report;
  const gone = new Set();
  const goneNodes = new Set();
  rep.cuts.forEach((c, k) => {
    if (cutsState[k].deleted || goneNodes.has(c.parent)) {
      gone.add(k);
      goneNodes.add(c.below);
      goneNodes.add(c.above);
    }
  });
  cutsState.forEach((st, k) => { if (st.isNew && (st.deleted || goneNodes.has(st.partNode))) gone.add(k); });
  return gone;
}
function refreshStates() {
  if (!result) return;
  const gone = removedSet();
  cutsState.forEach((st, k) => {
    const div = $("cuts").children[k];
    const e = div.querySelector(".state");
    const txt = st.deleted ? "removed" : gone.has(k) ? "removed with a parent cut" : st.isNew ? "new" : isEdited(st) ? "edited" : "";
    e.textContent = txt;
    e.className = "state" + (txt ? " edited" : "");
    div.classList.toggle("gone", gone.has(k));
    groups.planes.children[k].visible = !gone.has(k);
  });
  const any = cutsState.some(isEdited);
  $("resplit").disabled = busy || !any;
  $("resetcuts").disabled = busy || !any;
}
function addCard(k) {
  const st = cutsState[k];
  const div = document.createElement("div");
  div.className = "cut";
  div.innerHTML = cardHtml(st);
  div.querySelector(".title").addEventListener("click", () => focusCut(k));
  div.querySelector(".del").addEventListener("click", () => {
    st.deleted = !st.deleted;
    if (st.deleted && editing === k) focusCut(-1);
    refreshStates();
  });
  for (const b of div.querySelectorAll("[data-m]")) b.addEventListener("click", () => { focusCut(k, true); tcMode(b.dataset.m); });
  for (const inp of div.querySelectorAll("input")) {
    inp.addEventListener("input", () => {
      st[inp.dataset.k] = +inp.value;
      inp.nextElementSibling.textContent = inp.dataset.k === "off" ? `${inp.value} mm` : `${inp.value}°`;
      focusCut(k, true);
      toMesh(k);
      refreshStates();
    });
  }
  $("cuts").appendChild(div);
}
function buildCutEditor(rep) {
  cutsState = rep.cuts.map((c, k) => {
    const pl = groups.planes.children[k];
    const label = `Cut ${c.index}: ${c.axis === "tilted" ? "tilted" : `${c.axis} = ${fmt(c.plane.d, 1)} mm`}`;
    return { n0: pl.userData.n0.clone(), p0: pl.userData.p0.clone(), off: 0, a: 0, b: 0, deleted: false, isNew: false, label };
  });
  focusCut(-1);
  $("cuts").innerHTML = "";
  cutsState.forEach((_, k) => addCard(k));
  refreshStates();
  $("addcut").disabled = true;
}
function tcMode(m) {
  if (!tcontrols) return;
  tcontrols.setMode(m);
  // move only along the normal (local Z); tilt only about the in-plane axes
  tcontrols.showX = m === "rotate";
  tcontrols.showY = m === "rotate";
  tcontrols.showZ = m === "translate";
  document.querySelectorAll("#cuts .cut").forEach((d, j) => {
    for (const b of d.querySelectorAll("[data-m]")) b.classList.toggle("on", j === editing && b.dataset.m === m);
  });
}
function focusCut(k, keep) {
  editing = keep || editing !== k ? k : -1;
  if (editing >= 0 && cutsState[editing] && cutsState[editing].deleted) editing = -1;
  document.querySelectorAll("#cuts .cut").forEach((d, j) => d.classList.toggle("sel", j === editing));
  groups.planes.children.forEach((pl, j) => { pl.material.opacity = j === editing ? 0.38 : 0.12; });
  if (editing >= 0 && +$("explode").value !== 0) {
    $("explode").value = 0;
    applyExplode();
  }
  if (tcontrols) {
    if (editing >= 0) {
      tcontrols.attach(groups.planes.children[editing]);
      tcMode(tcontrols.mode || "translate");
    } else tcontrols.detach();
  }
  applyToggles();
}
// add a cut to the selected part: through its centre, across its longest side
$("addcut").addEventListener("click", () => {
  if (!result || selected < 0) return;
  const part = result.report.parts[selected];
  const box = new THREE.Box3().setFromObject(partMeshes[selected].mesh);
  box.translate(partMeshes[selected].mesh.position.clone().negate());
  const size = new THREE.Vector3();
  const c = new THREE.Vector3();
  box.getSize(size);
  box.getCenter(c);
  const ax = size.x >= size.y && size.x >= size.z ? 0 : size.y >= size.z ? 1 : 2;
  const n = new THREE.Vector3(ax === 0 ? 1 : 0, ax === 1 ? 1 : 0, ax === 2 ? 1 : 0);
  cutsState.push({ n0: n, p0: c, off: 0, a: 0, b: 0, deleted: false, isNew: true, partNode: part.node, label: `New cut in ${part.name}` });
  const pl = planeMesh(n, c);
  groups.planes.add(pl);
  addCard(cutsState.length - 1);
  focusCut(cutsState.length - 1, true);
  refreshStates();
});
$("resetcuts").addEventListener("click", () => {
  if (!result) return;
  // drop added planes, restore the rest
  while (groups.planes.children.length > result.report.cuts.length) {
    const pl = groups.planes.children[groups.planes.children.length - 1];
    groups.planes.remove(pl);
    pl.geometry.dispose();
  }
  buildCutEditor(result.report);
  groups.planes.children.forEach((_, k) => toMesh(k));
});
// The plan for the pipeline: kept cuts in order with node ids renumbered
// (a removed cut takes the cuts inside its parts with it), then added cuts.
function buildPlan() {
  const rep = result.report;
  const gone = removedSet();
  const map = new Map([[0, 0]]);
  let next = 1;
  const plan = [];
  const planeOf = (k) => {
    const { n, d } = editedPlane(k);
    return { normal: [n.x, n.y, n.z], d };
  };
  rep.cuts.forEach((c, k) => {
    if (gone.has(k)) return;
    plan.push({ parent: map.get(c.parent), ...(isEdited(cutsState[k]) ? planeOf(k) : { normal: c.plane.n, d: c.plane.d }) });
    map.set(c.below, next);
    map.set(c.above, next + 1);
    next += 2;
  });
  // leaves keep their node unless renumbered above; a leaf of a removed cut maps to nothing
  cutsState.forEach((st, k) => {
    if (!st.isNew || gone.has(k)) return;
    const parent = map.get(st.partNode);
    if (parent === undefined) return;
    plan.push({ parent, ...planeOf(k) });
    // a second added cut on the same part would need the new halves; keep one per part
    map.delete(st.partNode);
    next += 2;
  });
  return plan;
}
$("resplit").addEventListener("click", () => {
  if (!result || busy) return;
  const s = settingsJson();
  s.plan = buildPlan();
  $("log").textContent = "";
  select(-1);
  focusCut(-1);
  setBusy(true, "Splitting with your cuts…");
  status("Splitting " + loaded.name + " with your cuts…");
  worker.postMessage({ cmd: "split", settings: s });
});
addEventListener("keydown", (e) => {
  if (e.key === "Escape") {
    focusCut(-1);
    if (measureOn) clearMeasure();
  }
});

// ---------- protect brush (Chopper: user-painted seam penalty) ----------
// Painted spots are spheres in model mm; the search avoids cutting through them.
let paint = []; // {c: [x, y, z], r, w}: w 10 = avoid, -3 = prefer
let brushOn = false;
let painting = false;
const paintMats = {
  avoid: new THREE.MeshBasicMaterial({ color: 0xd6453d, transparent: true, opacity: 0.45, depthWrite: false }),
  prefer: new THREE.MeshBasicMaterial({ color: 0x2fae5b, transparent: true, opacity: 0.45, depthWrite: false }),
};
function addPaint(p, r, mode) {
  mode = mode || $("brushmode").value;
  const w = mode === "prefer" ? -3 : 10;
  const last = paint[paint.length - 1];
  if (last && last.w === w && Math.hypot(p.x - last.c[0], p.y - last.c[1], p.z - last.c[2]) < r * 0.4) return;
  paint.push({ c: [p.x, p.y, p.z], r, w });
  const s = new THREE.Mesh(new THREE.SphereGeometry(r, 20, 12), paintMats[mode]);
  s.position.copy(p);
  groups.paint.add(s);
  $("clearpaint").disabled = false;
}
function clearPaint(msg) {
  paint = [];
  for (const c of [...groups.paint.children]) {
    groups.paint.remove(c);
    c.geometry.dispose();
  }
  $("clearpaint").disabled = true;
  if (msg) status(msg);
}
function setBrush(on) {
  brushOn = on;
  if (on && measureOn) setMeasure(false);
  if (!on) brushCursor.visible = false;
  $("brush").classList.toggle("on", on);
  $("view").classList.toggle("painting", on);
  if (on && +$("explode").value !== 0) {
    $("explode").value = 0;
    applyExplode();
    applyToggles();
  }
}
$("brush").addEventListener("click", () => setBrush(!brushOn));
$("clearpaint").addEventListener("click", () => clearPaint("Painted areas cleared."));
function paintHit(e, world) {
  const r = renderer.domElement.getBoundingClientRect();
  ray.setFromCamera(new THREE.Vector2(((e.clientX - r.left) / r.width) * 2 - 1, -((e.clientY - r.top) / r.height) * 2 + 1), camera);
  const targets = groups.parts.children.length ? groups.parts.children : groups.model.children;
  const hit = ray.intersectObjects(targets)[0];
  if (world) return hit ? hit.point.clone() : null;
  // parts may be exploded: paint in assembled coordinates
  return hit ? hit.point.clone().sub(hit.object.position) : null;
}
renderer?.domElement.addEventListener("pointerdown", (e) => {
  if (!brushOn || e.button !== 0) return;
  const p = paintHit(e);
  if (!p) return; // empty space: orbit as usual
  painting = true;
  controls.enabled = false;
  addPaint(p, +$("brushsize").value);
});
// live brush cursor: a sphere of the brush size where the next dab would land
const cursorMats = {
  avoid: new THREE.MeshBasicMaterial({ color: 0xd6453d, transparent: true, opacity: 0.25, depthWrite: false }),
  prefer: new THREE.MeshBasicMaterial({ color: 0x2fae5b, transparent: true, opacity: 0.25, depthWrite: false }),
};
const brushCursor = new THREE.Group();
const cursorBall = new THREE.Mesh(new THREE.SphereGeometry(1, 24, 16), cursorMats.avoid);
const cursorRing = new THREE.Mesh(new THREE.SphereGeometry(1, 24, 16), new THREE.MeshBasicMaterial({ color: 0xffffff, wireframe: true, transparent: true, opacity: 0.35, depthTest: false }));
cursorBall.renderOrder = cursorRing.renderOrder = 5;
brushCursor.add(cursorBall, cursorRing);
brushCursor.visible = false;
scene.add(brushCursor);
function moveCursor(e) {
  const hit = brushOn && e ? paintHit(e, true) : null;
  brushCursor.visible = !!hit;
  if (!hit) return;
  const mode = $("brushmode").value === "prefer" ? "prefer" : "avoid";
  cursorBall.material = cursorMats[mode];
  cursorRing.material.color.set(mode === "prefer" ? 0x2fae5b : 0xd6453d);
  brushCursor.position.copy(hit);
  brushCursor.scale.setScalar(+$("brushsize").value);
}
// one raycast per frame at most (big meshes)
let cursorEv = null;
function queueCursor(e) {
  if (!brushOn) return;
  if (!cursorEv) requestAnimationFrame(() => { moveCursor(cursorEv); cursorEv = null; });
  cursorEv = e;
}
renderer?.domElement.addEventListener("pointermove", (e) => {
  queueCursor(e);
  if (!painting) return;
  const p = paintHit(e);
  if (p) addPaint(p, +$("brushsize").value);
});
renderer?.domElement.addEventListener("pointerleave", () => { brushCursor.visible = false; });
addEventListener("pointerup", () => {
  if (painting) {
    painting = false;
    controls.enabled = true;
    const nAvoid = paint.filter((p) => p.w > 0).length;
    status(`Painted: ${nAvoid} avoid, ${paint.length - nAvoid} prefer. The next split follows them.`);
  }
});

// ---------- tape measure ----------
// Click two points on the visible surface; shows the straight distance and its
// X, Y, Z parts in mm. A third click starts a new measurement.
let measureOn = false;
let mPts = [];
const mGroup = new THREE.Group();
mGroup.renderOrder = 6;
scene.add(mGroup);
const mDotMat = new THREE.MeshBasicMaterial({ color: 0x2f6fde, depthTest: false, transparent: true });
const mLineMat = new THREE.LineBasicMaterial({ color: 0x2f6fde, depthTest: false, transparent: true });
const mHover = new THREE.Mesh(new THREE.SphereGeometry(1, 16, 10), new THREE.MeshBasicMaterial({ color: 0x2f6fde, depthTest: false, transparent: true, opacity: 0.5 }));
mHover.renderOrder = 7;
mHover.visible = false;
scene.add(mHover);
let mLine = null;
function surfaceHit(e) {
  const r = renderer.domElement.getBoundingClientRect();
  ray.setFromCamera(new THREE.Vector2(((e.clientX - r.left) / r.width) * 2 - 1, -((e.clientY - r.top) / r.height) * 2 + 1), camera);
  const targets = groups.parts.children.length ? groups.parts.children : groups.model.children;
  const hit = ray.intersectObjects(targets)[0];
  return hit ? hit.point.clone() : null;
}
function clearMeasure() {
  mPts = [];
  for (const c of [...mGroup.children]) { mGroup.remove(c); if (c.geometry) c.geometry.dispose(); }
  mLine = null;
  $("measurelabel").hidden = true;
}
function addMeasurePoint(p) {
  if (mPts.length === 2) clearMeasure();
  mPts.push(p);
  const dot = new THREE.Mesh(new THREE.SphereGeometry(1, 16, 10), mDotMat);
  dot.position.copy(p);
  dot.renderOrder = 7;
  mGroup.add(dot);
  if (mPts.length === 2) {
    mLine = new THREE.Line(new THREE.BufferGeometry().setFromPoints(mPts), mLineMat);
    mLine.renderOrder = 6;
    mGroup.add(mLine);
    const d = mPts[1].clone().sub(mPts[0]);
    const prec = d.length() < 100 ? 1 : 0;
    $("measurelabel").innerHTML = `<b>${fmt(d.length(), prec)} mm</b><br><span>X ${fmt(Math.abs(d.x), prec)} · Y ${fmt(Math.abs(d.y), prec)} · Z ${fmt(Math.abs(d.z), prec)}</span>`;
    $("measurelabel").hidden = false;
    status(`Distance ${fmt(d.length(), 1)} mm` + (+$("explode").value > 0 ? " (on the exploded view: parts are moved apart)" : ""));
  }
}
// keep dots a constant size on screen and the label on the line's middle
function updateMeasure() {
  const k = camera.position.distanceTo(controls.target) * 0.006;
  for (const c of mGroup.children) if (c.isMesh) c.scale.setScalar(k);
  mHover.scale.setScalar(k);
  if (mPts.length === 2 && !$("measurelabel").hidden) {
    const mid = mPts[0].clone().add(mPts[1]).multiplyScalar(0.5).project(camera);
    const el = $("measurelabel");
    el.style.left = `${((mid.x + 1) / 2) * holder.clientWidth}px`;
    el.style.top = `${((1 - mid.y) / 2) * holder.clientHeight}px`;
    el.style.visibility = mid.z < 1 ? "visible" : "hidden";
  }
}
function setMeasure(on) {
  measureOn = on;
  if (on && brushOn) setBrush(false);
  $("measure").classList.toggle("on", on);
  $("view").classList.toggle("measuring", on);
  mHover.visible = false;
  if (!on) clearMeasure();
  else status("Measure: click two points on the model.");
}
$("measure").addEventListener("click", () => setMeasure(!measureOn));
let mDown = null;
renderer?.domElement.addEventListener("pointerdown", (e) => { if (measureOn && e.button === 0) mDown = [e.clientX, e.clientY]; });
renderer?.domElement.addEventListener("pointerup", (e) => {
  if (!measureOn || !mDown) return;
  const moved = Math.hypot(e.clientX - mDown[0], e.clientY - mDown[1]);
  mDown = null;
  if (moved > 4) return; // that was an orbit drag
  const p = surfaceHit(e);
  if (p) addMeasurePoint(p);
});
let mEv = null;
renderer?.domElement.addEventListener("pointermove", (e) => {
  if (!measureOn) return;
  if (!mEv) requestAnimationFrame(() => { const p = surfaceHit(mEv); mHover.visible = !!p; if (p) mHover.position.copy(p); mEv = null; });
  mEv = e;
});
renderer?.domElement.addEventListener("pointerleave", () => { mHover.visible = false; });
frameHooks.push(updateMeasure);

// ---------- results ----------
function showReport(rep, seconds) {
  const tb = $("parts").querySelector("tbody");
  tb.innerHTML = "";
  rep.parts.forEach((p, i) => {
    const tr = document.createElement("tr");
    const col = "#" + COLORS[i % COLORS.length].toString(16).padStart(6, "0");
    tr.innerHTML = `<td><span class="swatch" style="background:${col}"></span>${p.name}</td><td>${fmt(p.size_mm[0])} x ${fmt(p.size_mm[1])} x ${fmt(p.size_mm[2])}</td><td>plate ${p.plate}</td><td title="rough estimate; slice for real numbers">${fmt(p.filament_g)} g, ${fmt(p.print_hours, 1)} h</td>`;
    tr.title = `${p.triangles.toLocaleString()} triangles, ${fmt(p.volume_mm3 / 1000, 0)} cm³, orientation ${p.orientation}${p.bodies > 1 ? `, ${p.bodies} bodies` : ""}`;
    tr.addEventListener("click", () => select(i));
    tb.appendChild(tr);
  });
  const pins = rep.connectors.length;
  const kind = rep.connectors[0] ? { plug: "pegs", lip: "lips", dowel: "pins" }[rep.connectors[0].kind] || "connectors" : "connectors";
  const g = rep.parts.reduce((a, p) => a + p.filament_g, 0), h = rep.parts.reduce((a, p) => a + p.print_hours, 0);
  $("summary").textContent = `${rep.parts.length} parts on ${rep.plates} plate(s), ${rep.cuts.length} cuts, ${pins} ${kind}. About ${fmt(g)} g of PLA, ${fmt(h, 0)} h of printing (rough, 15% infill). Split in ${fmt(seconds, 1)} s.`;
  const as = $("assembly");
  as.innerHTML = "";
  for (const a of rep.assembly) {
    const li = document.createElement("li");
    li.textContent = a.replace(/^\d+\.\s*/, "");
    as.appendChild(li);
  }
  const w = $("warnings");
  w.innerHTML = "";
  for (const s of rep.warnings) {
    const li = document.createElement("li");
    li.textContent = s;
    w.appendChild(li);
  }
  if (!rep.warnings.length) w.innerHTML = '<li style="color:var(--muted)">None</li>';
}

// ---------- actions ----------
function loadBytes(name, bytes) {
  if (busy) return;
  result = null;
  $("log").textContent = "";
  setBusy(true, "Loading " + name);
  status("Loading " + name + "…");
  worker.postMessage({ cmd: "load", name, bytes }, [bytes]);
}
async function loadFile(f) {
  loadBytes(f.name, await f.arrayBuffer());
}
async function loadUrl(u) {
  const r = await fetch(u);
  if (!r.ok) return status(`Could not fetch ${u}: ${r.status}`, true);
  loadBytes(u.split("/").pop(), await r.arrayBuffer());
}
function onLoaded(m) {
  setBusy(false);
  loaded = { name: m.name, info: m.info };
  result = null;
  clearGroup(groups.parts);
  selected = -1;
  selBox.visible = false;
  clearGroup(groups.pins);
  clearGroup(groups.planes);
  partMeshes = [];
  rawModel = { positions: m.positions, indices: m.indices };
  modelKey = "";
  clearPaint();
  showModel();
  frame();
  status(`${m.name} loaded (${m.info.format.toUpperCase()}). Set the size and printer, then Split.`);
  $("summary").textContent = "Split the model to see its parts.";
  $("parts").querySelector("tbody").innerHTML = "";
  $("assembly").innerHTML = "";
  $("warnings").innerHTML = "";
  setBusy(false);
}
function onDone(m) {
  result = { report: m.report, files: m.files };
  setBusy(false);
  showParts(m.parts, m.report);
  showReport(m.report, m.seconds);
  buildCutEditor(m.report);
  frame();
  status(`${loaded.name}: ${m.report.parts.length} parts. Download the ZIP for STL, 3MF and the assembly guide.`);
}
function onZip(zip) {
  setBusy(false);
  const stem = (loaded ? loaded.name : "model").replace(/\.[^.]*$/, "");
  const a = document.createElement("a");
  a.href = URL.createObjectURL(new Blob([zip], { type: "application/zip" }));
  a.download = stem + "_parts.zip";
  document.body.appendChild(a);
  a.click();
  setTimeout(() => { URL.revokeObjectURL(a.href); a.remove(); }, 2000);
}

$("open").addEventListener("click", () => $("file").click());
$("file").addEventListener("change", (e) => { if (e.target.files[0]) loadFile(e.target.files[0]); e.target.value = ""; });
$("example").addEventListener("click", (e) => {
  e.stopPropagation();
  $("examplemenu").hidden = !$("examplemenu").hidden;
});
addEventListener("click", () => { $("examplemenu").hidden = true; });
for (const b of document.querySelectorAll("#examplemenu button")) {
  b.addEventListener("click", () => {
    $("examplemenu").hidden = true;
    loadExample(b.dataset.ex);
  });
}
function loadExample(which) {
  if (busy) return;
  result = null;
  $("log").textContent = "";
  setBusy(true, "Making the example");
  // examples come Z-up; Spot is about 1.7 units long, give it a size that needs a few parts
  $("up").value = "z";
  $("size").value = which === "figure" ? 520 : which === "car" ? "" : 450;
  if (which === "car") {
    $("shell").checked = true;
    $("shell").dispatchEvent(new Event("change"));
  }
  saveSettings();
  if (which === "spot") log("Spot the cow by Keenan Crane, released into the public domain (CC0).");
  worker.postMessage({ cmd: "example", which });
}
window.kakudaiExample = loadExample;
$("split").addEventListener("click", () => {
  if (!loaded || busy) return;
  if (!currentBed()) return status("Printer not found: pick one from the list or set a custom print volume.", true);
  $("log").textContent = "";
  select(-1);
  setBusy(true, "Splitting…");
  status("Splitting " + loaded.name + "…");
  worker.postMessage({ cmd: "split", settings: settingsJson() });
});
$("download").addEventListener("click", () => {
  if (!result || busy) return;
  setBusy(true, "Packing ZIP");
  const stem = loaded.name.replace(/\.[^.]*$/, "");
  worker.postMessage({ cmd: "zip", root: stem + "_parts" });
});

// drag and drop anywhere
let dragDepth = 0;
addEventListener("dragenter", (e) => { e.preventDefault(); dragDepth++; $("drop").hidden = false; });
addEventListener("dragleave", () => { if (--dragDepth <= 0) { dragDepth = 0; $("drop").hidden = true; } });
addEventListener("dragover", (e) => e.preventDefault());
addEventListener("drop", (e) => {
  e.preventDefault();
  dragDepth = 0;
  $("drop").hidden = true;
  const f = e.dataTransfer.files[0];
  if (f) loadFile(f);
});
// keyboard: O open, S split, F frame, E toggle explode
addEventListener("keydown", (e) => {
  if (e.target.tagName === "INPUT" || e.target.tagName === "SELECT" || e.ctrlKey || e.metaKey || e.altKey) return;
  const k = e.key.toLowerCase();
  if (k === "o") $("open").click();
  else if (k === "s") $("split").click();
  else if (k === "f") frame();
  else if (k === "b") setBrush(!brushOn);
  else if (k === "m") setMeasure(!measureOn);
  else if (k === "e") { $("explode").value = +$("explode").value > 0 ? 0 : 0.6; applyExplode(); applyToggles(); }
});

// for automated checks (scene contents without WebGL)
window.kakudai = { viewCube, addMeasurePoint, setMeasure, scene, groups, camera, editedPlane, cuts: () => cutsState, buildPlan, select: (i) => select(i), addPaint: (x, y, z, r, mode) => addPaint(new THREE.Vector3(x, y, z), r, mode), paint: () => paint, report: () => result && result.report };
