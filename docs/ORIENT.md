# kakudai-orient: orientation helpers for revit2print and kakudai

`crates/orient` is a dependency-free Rust crate (AGPL-3.0-or-later, same owner as revit2print).
Plain arrays in and out; builds for native and `wasm32-unknown-unknown`.

## API
```rust
use kakudai_orient::{dominant_z_rotation, min_obb, min_area_rect, normals, tiles, fits, Method};

// Building plan rotation (Z up). v: &[[f32; 3]], t: &[[u32; 3]] (revit2print Mesh p / f).
let r = dominant_z_rotation(&mesh.p, &mesh.f, 0.3);
// r.angle_deg in [-45, 45): main wall direction. Rotate the model by -r.angle_deg about Z
// to align walls with X and Y. r.confidence: share of wall area within 2 degrees of it.
// r.method: Walls (near-vertical faces, |nz| < 0.3) or Footprint (min-area rectangle of the
// XY hull, used when less than 30% of the wall area agrees).

let obb = min_obb(&points);          // general parts: axes, size, center
let rect = min_area_rect(&xy);       // 2D footprint rectangle (rotating calipers)
let n129 = normals(8);               // Chopper's candidate cut directions
let k = tiles(size, bed);            // print volumes needed for a box, any axis order
```

Tested: the 3-storey test house rotated by 0, 7, 17, 33 and -25 degrees is detected exactly
(0.00 degree error, confidence 1.0, under 0.1 ms). A box rotated 30 degrees about Z then 20 about X
gives its true minimum OBB within 0.1% volume.

## How revit2print could use it (proposal, revit2print not changed)
1. After loading and unit detection, call `dominant_z_rotation`. If `method == Walls` and
   `confidence >= 0.5` (Inferred threshold, tune on real models), rotate the mesh by `-angle_deg`
   about Z before cut planning, so plan cuts and bed fit follow the building's own axes. Record the
   angle in the report and settings; offer an override (0 = off, or a manual angle).
2. Everything downstream (`plan_cuts`, floor cuts, `pack_plates`, 3MF) stays axis-aligned in the
   rotated frame; no other change is needed. Parts are printed in that frame anyway.

### Dependency options
| Option | Pros | Cons |
|---|---|---|
| **git dependency pinned to a commit** (recommended once kakudai is on GitHub): `kakudai-orient = { git = "https://github.com/Scydact/kakudai", rev = "<sha>" }` | one source of truth, CI and Pages builds work, explicit upgrades | needs the kakudai repo pushed (user's OK pending) |
| path dependency `{ path = "../../../../../src/kakudai/crates/orient" }` | instant, local only | breaks CI and other machines; do not commit |
| copy `crates/orient/src/lib.rs` (one file, about 450 lines, no deps) with an attribution header | works today, no repo needed | two copies to keep in sync |

Suggested path: copy now if revit2print needs it before the kakudai repo exists, switch to the
pinned git dependency once it does.
