# kakudai: research and design basis

Date: 2026-12-03. Goal: split large statue-like models (bunny, pen, car parts, figurines, scans)
into printer-sized parts with connectors, in Rust, running in the browser (WASM), CLI and desktop.

Tags: **Tested** (seen here), **Manual** (vendor docs), **Online** (web source or source code read),
**Inferred** (my reading or recollection, verify before relying on it).

Inputs used: PrusaSlicer source (AGPL-3.0), OrcaSlicer source (AGPL-3.0), crates.io, web guides, revit2print core.

---

## 1. What the problem needs

| Need | Why for statues | Source |
|---|---|---|
| Robust repair before cutting | Scans have open bases and small defects; the Stanford bunny has 5 base holes; cutting an open mesh leaks its defects into every part | Tested (M0) / Inferred |
| Cuts in any direction, not only X/Y/Z | Organic shapes split better along their own axes (neck, waist, limbs) | Inferred, Online (Chopper) |
| Cut placement that avoids details and thin parts | Seams through faces, fingers or ears look bad and leave no room for connectors | Online (Chopper) |
| Connectors sized to the section | Thin features (ears, swords, pen tips) cannot take a 5 mm pin | Online (Chopper limitations) / Inferred |
| Every part watertight and fitting the bed | Same bar as revit2print (Orca manifold check) | Tested (revit2print) |
| Large meshes in a browser tab | Scans of 1 to 10 M triangles | Tested (revit2print: 12 M tris in 8 s, 1.75 GB) |

Not needed for statues: Revit element split, exterior visibility for interior removal, stairs, slabs.

## 2. Partitioning: how to choose the cuts

### 2.1 Chopper (Luo, Baran, Rusinkiewicz, Matusik, SIGGRAPH Asia 2012). Online (paper read in full)
**Search**
- Builds a BSP tree of planar cuts (binary tree = assembly order reversed). BSP gives printability
  (recurse until every part fits) and assemblability (reverse the cut order) by construction.
- **Beam search**, width b = 4 in all results. Each step cuts the **largest part** (highest
  parts estimate) of each tree in the beam. Stops when every part in every beam tree fits; returns the
  best. b = 4 gives modest gains over greedy at ~4x time; depth-first with backtracking was no better
  than greedy.
- **Candidate normals**: 129 directions from a thrice-subdivided octahedron (one of each opposite
  pair), plus the 3 axes of the part's minimum oriented bounding box (OBB). **Offsets** every 0.5 cm
  over the part's extent along each normal.
- **Diversity**: candidates from one parent are sorted by score; a tree is dropped if it is within
  0.1 x print-volume diagonal (RMS plane distance) of one already kept. Then the b best overall stay.
- **Batching**: for each normal, evaluate each objective over all offsets at once (one sweep along
  the normal gives every cross-section: O(k + n + c) instead of O(kn + c)). Parallel over normals:
  5.9x speedup on 8 threads.
- Any objective may return infinity (cut infeasible); the rest are then skipped for that cut.

**Objectives**, score f(T) = sum of a_k f_k(T), all unitless. Weights used for every result:
| Term | Definition | Weight |
|---|---|---|
| f_part | sum over parts of Theta(P) / Theta_0, where Theta(P) = number of print volumes tiling the part's min OBB (regular grid), Theta_0 for the input | 1 |
| f_util | max over parts of 1 - V_P / (Theta(P) * V_print): penalises parts that waste print volumes (stops tiny cuts) | 0.05 |
| f_connector | per cross-section island G: a_G = area of the convex hull of feasible connector spots, offset by connector radius; A_G = island area; max over islands of max(A_G / a_G - T_c, 0), T_c = 10; infinite if an island has no feasible spot | 1 |
| f_fragility | 0 or infinite: infinite if the cut leaves a thin fin or bridge (see below) | 1 |
| f_seam | seam cost along each cut's boundary: integral of a per-point penalty (default ambient occlusion: seams in self-occluded spots are cheap; can also be texture edges or user paint), / OBB diagonal; plus an estimate for unfinished parts | 0.1 |
| f_symmetry | RMS distance between cut-plane samples and their mirror about the model's dominant symmetry plane (found by testing 500 planes through the centroid, Hausdorff on 10,000 surface samples, accepted if < 0.1 x bbox diagonal) | 0.25 |
| f_structure | optional FEM stress (tension + shear) integrated over each cut, needs gravity direction; slow | not in the table |

Notes from the paper: only a_util, a_seam, a_symmetry need tuning; fragility and connector mostly act
as hard constraints. The seam term alone favours cutting off tiny pieces; utilisation balances it.

**Connector feasibility detail**: candidate spots sampled on a uniform grid over each cross-section;
a spot is valid if the female connector (approximated by a few spheres) fits, checked against a
distance field inside the object. Later cuts invalidate spots they intersect.

**Fragility detail**: on the part surface, take vertices whose normal is within T_n = 0.95 (dot) of the
cut normal, or whose one-ring edges are not split cleanly into two contiguous groups. Shoot a ray from
each toward the plane; if it reaches the plane without hitting the mesh and the distance is below
1.5 x connector diameter, the cut is fragile (infinite). Computed once per normal.

**Connector placement** (after the search): simulated annealing over subsets of candidate spots,
minimising 1e10 x (interfering pairs) + sum over islands of C_i / (1e-5 + max(0, c_i)), where C_i is the
island area and c_i the area covered by connectors (each covers pi r_C^2, r_C = 20 x connector radius,
clamped to 0.5 sqrt(C_i) on small islands; overlap within 2 r_C is subtracted). 15,000 zero-temperature
iterations then 300,000 with linear cooling. Connectors were pentagonal prisms (male on one side) to
stop rotation; size reduced by hand for thin models.

**Results**: 16 models, 1.7 k to 50 k vertices, 4 to 11 parts, 48 s to 7.5 min on a 2009 quad-core i7
(4 cores, 8 threads). User study (6 people): Chopper always had equal or fewer parts and lower objective
scores; e.g. armadillo 5 parts in 139 s vs users' 6 to 9 parts in 4 to 12 min.

**Limitations stated**: planar cuts only (users wanted e.g. head and tail cut independently, curved
seams); one connector type and size per model; users want more control (suggested cuts, user decides).

### 2.2 kakudai approach (proposed, adapted from Chopper)
1. **Search**: Chopper's BSP beam search, b = 4 default (b = 1 "fast" option for preview), cut the
   largest part first, same diversity pruning, stop when all parts fit. Tested by them; Online
2. **Candidates**: 129 octahedron normals + part OBB axes + the printer axes (X, Y, Z; statues often
   want a level base cut). Offsets every 5 mm at print scale (scale-aware: 0.5 cm is the paper's value
   in model units). Inferred for the extra axes
3. **Batched sections**: per normal, sort vertices by height and sweep to get all cross-sections in
   one pass (area, perimeter, islands, holes). Parallel over normals with rayon (works in WASM threads).
   This is the inner loop; our scale is 100 k to 5 M triangles vs their 50 k vertices, so expect to need
   a simplified proxy mesh (meshopt, e.g. 100 k tris) for the search and the full mesh only for the
   final cuts. Inferred
4. **Objectives**: f_part, f_util, f_connector, f_fragility, f_seam, f_symmetry with the paper's weights
   as defaults. Skip f_structure (FEM, needs gravity; statues are mostly compression). Changes:
   - Theta(P): count bed tiles over the min OBB but allow the bed's 90 degree rotation and any
     orientation (part can be laid on its cut face); use the real bed size from the printer profile.
   - Connector feasibility uses the chosen pin size (default dowel) and a 2D distance field of the
     section (i_overlay offset or raster), not 3D spheres, for the first version. Inferred
   - Seam penalty: ambient occlusion via the BVH (rays per vertex on the proxy mesh); later user paint
     ("don't cut here") in the web UI. Online (paper) / Inferred
   - Add a printability bonus: a part whose largest flat cut face can sit on the bed needs fewer
     supports. Inferred, not in the paper
5. **Connector placement**: start greedy (farthest-point sampling, 2 to 4 per island, min 2 to stop
   rotation), then optionally the paper's simulated annealing. Fallback chain for thin islands:
   smaller pin, one D-shaped pin, none + warning (paper: one size per model was a limitation).
6. **Islands and slivers**: judge by printed volume and extents at target scale, not by triangle
   count. f_util already discourages slivers. Online / Inferred
7. **User control later**: store cuts as (normal, offset) with offset normalised to the part
   (0 = middle) so planes can be dragged; the paper's conclusion also points to "suggest, user decides".

### 2.3 User options in Chopper and what kakudai does with them (Online: paper re-read 2026-12-03)
| Chopper option | Paper | kakudai |
|---|---|---|
| Paint the surface to steer seams | Section 3.2.4: the seam penalty "is by default based on ambient occlusion ... but we can also use texture edges ... or user input painted onto the model"; Figure 11: "The user may indicate an area that should not be cut" | **Protect brush** in the web app: painted spots (spheres, model mm) add weight x (1 - d/r) per mm of seam (weight 10, vs visibility at most 1), so the search moves cuts away; axis cuts slide within the range that keeps the piece count; the report warns when a cut still crosses a spot. Tested |
| Gravity direction for the stress analysis | Section 3.2.3, needs FEM; also an upright orientation | **Up axis** setting (Z, Y, X, down variants) fixes the model's orientation; no FEM yet |
| Objective weights | Table of weights; "the precise desires of a user are difficult to express as objective weights" | Weights in `settings.search` (JSON), not in the UI |
| Connector pattern and size | "Chopper places connectors, according to a user-provided pattern" | Type, size or auto, clearance |
| Suggestions, user decides the plane | Conclusion: Chopper "could interactively provide suggestions for cutting planes ... the user would be responsible for the final cutting plane" | **Cut editor**: move or tilt any suggested cut, re-split with your cuts |

Done since: the "cut here" brush (negative weight). Possible next steps: texture-edge seams, a
structural (stress) term with the up axis as gravity, and suggestions shown while dragging.

## 3. Connectors

### 3.1 What existing tools do
| Tool | Types | Shapes / profile | Tolerance model | How applied |
|---|---|---|---|---|
| PrusaSlicer 2.6+ (AGPL) | Plug, Dowel, Snap | Triangle, Square, Hexagon, Circle; Prism or Frustum | radius and height tolerance as scale fractions; dowel hole deepened on both ends, dowel centred | **Plug = extra solid part on one side + negative volume on the other; booleans happen at slicing time, not in the mesh** (Online: `CutUtils.cpp`) |
| OrcaSlicer / Bambu Studio | same lineage as Prusa | same | same | same; 3MF stores parts with a `subtype` attribute (normal / negative part) (Online: `bbs_3mf.cpp`) |

Details worth copying (Online, PrusaSlicer source, AGPL so porting with attribution is allowed):
- **Frustum dowel** is a bi-cone (diamond profile): self-centring, prints without supports.
- **Snap** is a split pin with a bulge; the hole side is a plain cylinder.
- Plug hole gets extra depth so the plug never bottoms out; dowel holes get extra depth on both sides.

### 3.2 Reliability (Online, guides; not controlled tests)
- Separate dowels (filament, steel, printed lying flat) are stronger than plugs printed in place:
  upright printed pegs snap between layers. Printed pegs are fine for alignment only.
- Clearance advice ranges 0.15 to 0.3 mm (some say 0.5). All guides recommend a test coupon.
- Suggested sizes: printed pins 4 to 5 mm with hole +0.25 mm; 3 mm steel dowel in a 3.1 mm hole.

### 3.3 kakudai defaults (proposed, per user decision "pins or pegs")
- **Default: Dowel** (separate pin), circle, Ø from section size (1.75 filament, 3, 4, 5 mm presets),
  radial clearance 0.2 mm, hole depth 1.5 x Ø per side, 0.25 mm end gap per side. Pins exported as
  one STL, printed lying down. Online
- **Option: Plug** (built-in peg) with Frustum profile for self-centring, for alignment-only joints.
  Peg goes on the part whose cut face is not on the bed when printed. Inferred
- **Options later**: D-shape or square for anti-rotation when only 1 connector fits; Snap.
- **Placement**: on each section island, shrink the outline by (hole radius + min wall 1.2 mm),
  then pick 2 to 4 points by farthest-point sampling (minimum 2 per island to stop rotation). Depth
  check with BVH rays on both sides. If no point fits: try a smaller pin, then 1 shaped pin
  (D or square), then none + warning (glue only). Report faces without connectors. Inferred
- **Fit-test coupon**: small block pair with the chosen pin and clearances, printable in minutes.
- **Reinforcement modifiers (3MF)**: belong to the later car-shell feature (section 4.1), not v1.
- **Part IDs** engraved on the cut face only, never on the outer skin; skip with warning if the face
  is too small. Inferred

## 4. Geometry kernel: how to make holes and pegs

Two output paths, two strategies:

| Output | Strategy | Notes |
|---|---|---|
| **3MF for Orca / Bambu / Prusa** | Write the part, plus each plug as an extra solid part and each hole as a **negative part** in the same object; the slicer does the boolean per layer | Robust, no mesh booleans. Same as the slicers' own cut tool. Online (source). Must verify import in Orca and Bambu Studio |
| **STL, preview, other slicers** | Real mesh booleans | Needs a robust kernel |

Rust boolean kernels (crates.io data 2026-12-03):
| Crate | License | Kind | Notes |
|---|---|---|---|
| `manifold-rust` 0.19.6 | Apache-2.0 | pure Rust port of Manifold | 264 k downloads, active (Nov 2026), has a WASM demo. Best fit. Online |
| `manifold-csg` 0.4.2 | Apache-2.0 / MIT | bindings to C++ Manifold | C++ in WASM needs a second runtime (Emscripten); harder with wasm-bindgen threads. Online |
| `boolmesh` 0.2.3 | MPL-2.0 | pure Rust, Manifold-inspired | MPL is file-level copyleft, compatible with AGPL. Online |
| `meshbool` | Apache-2.0 | pure Rust port | small project. Online |

With a robust kernel, an arbitrary-plane cut with cap is just an intersection with a half-space
(Manifold has split-by-plane), so the revit2print `cut.rs` (axis-aligned, element-based) is not
needed for kakudai. Manifold requires manifold input, so **repair is the gate** (section 5).

Recommendation: `manifold-rust` for cuts, holes and pegs in every output; also write negative parts
in 3MF as a fallback mode if the kernel fails on a part. Benchmark first (M0): cut a 1 M tri bunny,
add 4 holes, native and WASM. Inferred

Other crates: `i_overlay` (MIT/Apache, 2D polygon booleans and offsets, for section outlines and
connector placement), `parry3d` (Apache, queries), `meshopt` (MIT/Apache, simplification for preview),
`fast-surface-nets` (MIT/Apache, voxel remesh fallback). Online

### 4.1 3MF volume types and per-volume settings (Online, OrcaSlicer `bbs_3mf.cpp`, `Model.cpp`)
- In `Metadata/model_settings.config`, each `<object>` lists `<part id=".." subtype="..">`.
  Subtypes: `normal_part`, `negative_part`, `modifier_part`, `support_enforcer`, `support_blocker`.
- Each part carries `<metadata key=".." value=".."/>` entries: `name`, `matrix` (4x4), source info, and
  any per-volume print setting, e.g. `sparse_infill_density` = `100%`, `wall_loops` = `4`.
  Object-level settings use the same key/value form on the `<object>`.
- So kakudai can emit, per printed part: the part mesh (`normal_part`), plugs (`normal_part`), holes
  (`negative_part`, if not cut into the mesh), and optional support blockers under cut faces.
- **Car-shell support feature (later, user request 2026-12-03)**: thin shells (car body panels) get
  `modifier_part` volumes with a higher infill percent (and extra walls) where connectors or bosses
  sit, so the joint area is solid while the rest of the panel prints normally.
- To verify when that feature is built: import in OrcaSlicer and Bambu Studio and check the modifiers apply. PrusaSlicer
  uses a different 3MF config file; support it later if needed.

## 5. Repair (before cutting)
- Pipeline: weld, drop degenerate and duplicate faces, orient consistently, fill holes, detect
  self-intersections and non-manifold edges, report. Reject or warn clearly; never cut silently.
- Hole fill: minimal-area triangulation with fairing (Liepa 2003 style) for scan bases; flat fill
  option for big planar openings (a scan's cut-off base). Inferred
- Fallback for hopeless meshes: voxel remesh (surface nets) at a user-visible resolution; loses fine
  detail, so warn. Inferred
- Candidate crate: `mesh-repair` (MIT/Apache) advertises hole fill, winding fix, remesh and a scan
  preset, but crates.io shows odd version data; evaluate before use. Online
- Research note: common repair tools (MeshFix, PyMeshLab, Blender) shift the surface away from the
  original; keep repair minimal and local. Online (arXiv 2610.14113)

## 6. Inputs, outputs, scale
- Inputs: STL (binary, ASCII; reader exists), OBJ, PLY (Stanford scans are PLY), 3MF.
- Units: ask the user, or detect from size; target size by longest side, scale or percent.
- Outputs (reuse revit2print core): parts STL, plates 3MF with real printer profiles (OrcaSlicer list,
  36-plate split already solved), pins STL, assembly sequence text (reverse cut order, from the BSP
  tree), settings JSON, exploded view and assembly map images, estimates
  (filament grams, print hours). Tested (revit2print)

## 7. Example models and what they stress
| Model | Stresses | Source / license |
|---|---|---|
| Stanford bunny (PLY, 69 k tris, open base) | repair, organic cuts, ears = thin features | Stanford 3D Scanning Repository, credit requested; keep out of the repo |
| Bunny subdivided 1.1 M tris | speed in WASM | made from the above (Loop subdivision) |
| Pen / long thin object | many cuts along one axis, small sections, connector fallback | synthetic |
| Car parts (body panels, shells) | **thin walls**: connectors need bosses or lap joints; later, not v1 | user models |
| Thingi10K subset | broad robustness; per-file licenses | check each |

## 8. Architecture
- New app `kakudai`, AGPL-3.0, own repo (proposed `Scydact/kakudai`).
- Shared code from revit2print: STL streaming and weld, BVH, plate packing, 3MF writer with printer
  profiles, ZIP, image rendering, settings persistence, web shell (worker, COOP/COEP service worker,
  Pages CI). Options: a shared crate published from the revit2print repo as a git dependency, or a
  one-time copy. Shared crate is cleaner, copy is faster to start. Decision needed.
- New in kakudai: mesh kernel (manifold-rust), repair, arbitrary-plane partitioner (beam search),
  connectors, 3D preview (three.js) in the web app.

## 9. Milestones (revised)
| Step | Content | Effort (Inferred) |
|---|---|---|
| M0 | Repo, shared code, `manifold-rust` spike: cut + holes on bunny 1 M tris, native and WASM timings | 3 to 4 days |
| M1 | Load (STL/OBJ/PLY/3MF), repair + report, scale, axis-only auto split to bed (fast first result), outputs | 5 to 7 days |
| M2 | Connectors: dowel + pins file, plug, placement and fallback, fit coupon, engraved IDs | 5 days |
| M3 | Chopper-style beam search (129 normals + OBB axes, batched sections on a proxy mesh, 6 objectives), connector annealing optional | 7 to 10 days |
| M4 | Web app with 3D preview, desktop app, CLI parity; draggable planes later | 5 days |
| Later | Car shells: connector bosses or lap joints, 3MF infill-percent modifier volumes at joints | 5 to 7 days |
| M5 | Resin: hollowing, drain holes (last, per user). Done 2026-12-03, docs/M5.md | 5 to 7 days |

### 9.1 Roadmap after user testing (requested 2026-12-03; all four done, docs/M6.md)
| Item | Notes |
|---|---|
| View cube | Clickable cube in a corner of the 3D view: faces, edges and corners snap the camera. |
| Peg shapes: square, hex | Round pegs print poorly on FDM and are weak in shear when stood upright. Add square and hex pegs (flats on the bed, keyed against rotation). |
| Change model scale | Scale by factor or percent, not only by longest side. |
| Tape measure | Click two points on the model in the 3D view and show the distance in mm. |

Fixed from the same round: live brush cursor, ghosted parts were drawing solid and out of order
when a part was selected, no highlight on the selected part.

## 10. Decisions
- 2026-12-03: own repo `Scydact/kakudai`. Shared code: start with a one-time copy of the needed
  revit2print modules (faster start); extract a shared crate later only if both keep changing.
  (Copy chosen by default; the user did not pick between the two.)
- 2026-12-03: car parts / thin shells (connector bosses, lap joints) planned for later, not v1.
- 2026-12-03: 3MF infill-percent modifiers are part of the later car-shell feature, not M2.
- Open: accept `manifold-rust` as the kernel if M0 benchmarks are fine.
- 2026-12-03: Chopper paper read in full; section 2 updated with its exact method and weights.
- 2026-12-03: `manifold-rust` accepted as the kernel (M0). Engine chosen once per model from
  kakudai's own self-intersection scan (faster than Manifold's on clean meshes). See `docs/M1.md`.
- 2026-12-03: `zip` crate (deflate via flate2 rust backend) added for 3MF input, per user.
- 2026-12-03: M3 cut search implemented (`docs/M3.md`). Parts may print in their minimum-OBB frame.
  Orientation helpers split into the dependency-free `kakudai-orient` crate for revit2print
  (`docs/ORIENT.md`).

## Sources
- Chopper paper (read in full): https://gfx.cs.princeton.edu/pubs/Luo_2012_CPM/chopper.pdf
- Chopper project page: https://gfx.cs.princeton.edu/pubs/Luo_2012_CPM/index.php
- Interactive partitioning (secondary description of Chopper): https://yongjinliu.github.io/files/2018-Interactive-Partitioning-of-3D-Models-into-Printable-Parts.pdf
- PrusaSlicer Cut tool docs: https://help.prusa3d.com/article/cut-tool_1779
- PrusaSlicer source (`CutConnector.hpp`, `CutUtils.cpp`, `TriangleMesh.cpp`): https://github.com/prusa3d/PrusaSlicer
- OrcaSlicer source (`bbs_3mf.cpp`): https://github.com/OrcaSlicer/OrcaSlicer
- Manifold Rust discussion: https://github.com/elalish/manifold/discussions/1370
- manifold-rust: https://github.com/larsbrubaker/manifold-rust
- manifold-csg: https://docs.rs/manifold-csg/latest/manifold_csg/
- boolmesh: https://github.com/komietty/boolmesh
- meshbool: https://github.com/BorgerLand/meshbool
- mesh-repair crate: https://docs.rs/mesh-repair
- MeshRepair paper: https://arxiv.org/pdf/2610.14113
- Joint guides: https://siraya.tech/blogs/news/3d-print-joints, https://partform.eu/guides/splitting-oversized-parts, https://www.tripo3d.ai/blog/print-joints-keys-pins-alignment
- Bambu 3MF contents: https://dev.to/joyfunc/whats-actually-inside-a-bambuorca-3mf-24p0
