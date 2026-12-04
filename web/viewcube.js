// View cube: a small labelled cube in the top-right corner of the 3D view that
// turns with the camera. Click a face, edge or corner to look from there.
// Z is up; Front looks along +Y (camera on the -Y side), as in most slicers.
import * as THREE from "three";

const SIZE = 110; // css px
const PAD = 12;
const LABELS = { "0,0,1": "Top", "0,0,-1": "Bottom", "0,-1,0": "Front", "0,1,0": "Back", "1,0,0": "Right", "-1,0,0": "Left" };

function labelTexture(text, dark) {
  const c = document.createElement("canvas");
  c.width = c.height = 128;
  const g = c.getContext("2d");
  g.fillStyle = dark ? "#3a4250" : "#f4f6f9";
  g.fillRect(0, 0, 128, 128);
  g.fillStyle = dark ? "#e8ebf0" : "#2a3140";
  g.font = "700 34px system-ui, sans-serif";
  g.textAlign = "center";
  g.textBaseline = "middle";
  g.fillText(text, 64, 66);
  const t = new THREE.CanvasTexture(c);
  t.colorSpace = THREE.SRGBColorSpace;
  return t;
}

export function makeViewCube(renderer, camera, controls, holder, isDark) {
  const scene = new THREE.Scene();
  const cam = new THREE.OrthographicCamera(-0.95, 0.95, 0.95, -0.95, 0.1, 10);
  const pickables = [];
  const dark = isDark();
  const edgeColor = dark ? 0x59637a : 0xd5dae3;
  const hoverColor = 0x2f6fde;
  // 26 pieces: 6 faces (0.6 wide), 12 edges and 8 corners (0.2), filling a unit cube
  for (let x = -1; x <= 1; x++)
    for (let y = -1; y <= 1; y++)
      for (let z = -1; z <= 1; z++) {
        const d = [x, y, z];
        const nz = d.filter((v) => v !== 0).length;
        if (!nz) continue;
        const dims = d.map((v) => (v === 0 ? 0.6 : 0.2));
        const geo = new THREE.BoxGeometry(...dims);
        let mat;
        if (nz === 1) {
          const label = LABELS[d.join(",")];
          // label on the outward side only; text upright when seen from the default view
          const side = new THREE.MeshBasicMaterial({ color: dark ? 0x3a4250 : 0xf4f6f9 });
          const lab = new THREE.MeshBasicMaterial({ map: labelTexture(label, dark) });
          const idx = x ? (x > 0 ? 0 : 1) : y ? (y > 0 ? 2 : 3) : z > 0 ? 4 : 5;
          mat = Array.from({ length: 6 }, (_, i) => (i === idx ? lab : side));
        } else mat = new THREE.MeshBasicMaterial({ color: edgeColor });
        const m = new THREE.Mesh(geo, mat);
        m.position.set(x * 0.4, y * 0.4, z * 0.4);
        m.userData.dir = new THREE.Vector3(x, y, z).normalize();
        // rotate label textures so they read upright from the matching view
        if (nz === 1) orientLabel(m, d);
        scene.add(m);
        pickables.push(m);
      }
  const outline = new THREE.LineSegments(
    new THREE.EdgesGeometry(new THREE.BoxGeometry(1, 1, 1)),
    new THREE.LineBasicMaterial({ color: dark ? 0x8a94a6 : 0x8a94a6 }),
  );
  scene.add(outline);
  // axis stubs from the cube's lower front-left corner: X red, Y green, Z blue
  const o = new THREE.Vector3(-0.5, -0.5, -0.5);
  for (const [v, c] of [[[1, 0, 0], 0xd6453d], [[0, 1, 0], 0x2fae5b], [[0, 0, 1], 0x2f6fde]]) {
    const g = new THREE.BufferGeometry().setFromPoints([o, o.clone().add(new THREE.Vector3(...v).multiplyScalar(0.75))]);
    scene.add(new THREE.Line(g, new THREE.LineBasicMaterial({ color: c })));
  }

  let hover = null;
  function setHover(m) {
    if (hover === m) return;
    const paint = (mesh, on) => {
      const mats = Array.isArray(mesh.material) ? mesh.material : [mesh.material];
      for (const mt of mats) {
        if (mt.userData.base === undefined) mt.userData.base = mt.color.getHex();
        mt.color.setHex(on ? (mt.map ? 0xa8c4f5 : hoverColor) : mt.userData.base);
      }
    };
    if (hover) paint(hover, false);
    hover = m;
    if (hover) paint(hover, true);
    holder.style.cursor = m ? "pointer" : "";
  }

  function rect() {
    const r = holder.getBoundingClientRect();
    return { x: r.right - SIZE - PAD, y: r.top + PAD, r };
  }
  function pick(e) {
    const { x, y } = rect();
    const u = (e.clientX - x) / SIZE, v = (e.clientY - y) / SIZE;
    if (u < 0 || u > 1 || v < 0 || v > 1) return undefined; // outside the cube's square
    const ray = new THREE.Raycaster();
    ray.setFromCamera(new THREE.Vector2(u * 2 - 1, -(v * 2 - 1)), cam);
    const hit = ray.intersectObjects(pickables)[0];
    return hit ? hit.object : null;
  }

  // smooth turn to look from direction d at the same target and distance
  let anim = null;
  function lookFrom(d) {
    const t = controls.target.clone();
    const dist = camera.position.distanceTo(t);
    let dir = d.clone();
    // straight up or down: nudge so OrbitControls (Z up) keeps a heading, Front at the bottom
    if (Math.abs(dir.z) > 0.999) dir = new THREE.Vector3(0, -0.002, Math.sign(dir.z)).normalize();
    const from = camera.position.clone().sub(t).normalize();
    anim = { from, to: dir, t0: performance.now(), dist, target: t };
  }
  function step() {
    if (!anim) return;
    const k = Math.min(1, (performance.now() - anim.t0) / 350);
    const e = k * k * (3 - 2 * k);
    const q = new THREE.Quaternion().setFromUnitVectors(anim.from, anim.to);
    const qk = new THREE.Quaternion().slerp(q, e);
    const dir = anim.from.clone().applyQuaternion(qk);
    camera.position.copy(anim.target).addScaledVector(dir, anim.dist);
    camera.lookAt(anim.target);
    if (k >= 1) anim = null;
  }

  // capture phase on the holder: clicks on the cube never reach the orbit controls
  let downOnCube = false;
  holder.addEventListener("pointerdown", (e) => {
    const m = pick(e);
    if (m === undefined) return;
    downOnCube = true;
    e.stopPropagation();
    e.preventDefault();
  }, true);
  holder.addEventListener("pointerup", (e) => {
    if (!downOnCube) return;
    downOnCube = false;
    e.stopPropagation();
    const m = pick(e);
    if (m) lookFrom(m.userData.dir);
  }, true);
  holder.addEventListener("pointermove", (e) => {
    const m = pick(e);
    setHover(m || null);
  });
  holder.addEventListener("pointerleave", () => setHover(null));

  function render() {
    step();
    // the cube turns with the camera: same view direction and up
    const dir = camera.position.clone().sub(controls.target).normalize();
    cam.position.copy(dir).multiplyScalar(3);
    cam.up.copy(camera.up);
    cam.lookAt(0, 0, 0);
    const w = holder.clientWidth, h = holder.clientHeight;
    renderer.setScissorTest(true);
    renderer.setViewport(w - SIZE - PAD, h - SIZE - PAD, SIZE, SIZE);
    renderer.setScissor(w - SIZE - PAD, h - SIZE - PAD, SIZE, SIZE);
    renderer.autoClear = false;
    renderer.clearDepth();
    const tm = renderer.toneMapping;
    renderer.toneMapping = THREE.NoToneMapping;
    renderer.render(scene, cam);
    renderer.toneMapping = tm;
    renderer.autoClear = true;
    renderer.setScissorTest(false);
    renderer.setViewport(0, 0, w, h);
  }
  return { render, lookFrom, busy: () => !!anim };
}

// BoxGeometry maps each side's texture with its own u/v; spin the label side so the
// text reads upright: side faces upright with Z up, Top/Bottom with Front at the bottom.
function orientLabel(mesh, d) {
  const [x, y, z] = d;
  const uv = mesh.geometry.attributes.uv;
  const idx = x ? (x > 0 ? 0 : 1) : y ? (y > 0 ? 2 : 3) : z > 0 ? 4 : 5;
  // three.js box side order: +x, -x, +y, -y, +z, -z; 4 vertices per side
  const turns = { 0: 3, 1: 1, 2: 2, 3: 0, 4: 0, 5: 2 }[idx]; // quarter turns, found by eye
  if (!turns) return;
  for (let i = idx * 4; i < idx * 4 + 4; i++) {
    let u = uv.getX(i) - 0.5, v = uv.getY(i) - 0.5;
    for (let k = 0; k < turns; k++) [u, v] = [-v, u];
    uv.setXY(i, u + 0.5, v + 0.5);
  }
  uv.needsUpdate = true;
}
