# Thin shells (car bodies): lip joints and joint reinforcement

Date: 2026-12-03. Tags as in RESEARCH.md. Test model: the generated car-body shell (Example menu,
`example::car_shell`): hull of spheres, 2 mm wall, open bottom, 565 x 240 x 111 mm.

## Problem (Tested)
With pins, every cut face of the shell said "no room for a pin; glue only" (a 2 mm wall cannot
hold a 1.75 mm pin with 1.2 mm walls), and no face could take an engraved name.

## Lip joints (`--connector lip`, web: Thin shell)
Per cut and section island, in the cut plane frame:
1. inside = the island's convex hull minus the wall (works for closed rings and open U-strips);
2. band = wall grown by the lip width (4 mm), kept inside, 0.3 mm inside the outline, minus the
   other part's wall (plus clearance) at every 1 mm level the lip reaches (8 mm);
3. below the cut the band is grown 0.6 mm so it overlaps into the wall and fuses; above the cut a
   0.1 mm smaller band slides into the other part, which gets a clearance cut (0.2 mm);
4. the lip is clipped to the cells of the parts it ends up in (later cuts), 0.3 mm short of them.
The lip side is the -n part; the split keeps the lip length free on the bed.

Getting watertight parts took several fixes (each Tested with an edge-use check on the STLs):
- the lip only touching the wall along a line (2 bodies) -> overlap into the wall;
- the lip leaving the shell where the wall curves -> stay inside the outline at every level;
- 2D profiles with edges of 0.001 to 0.05 mm (from offsets) extruded into solids with coincident
  vertices (pinches, edges used 4 times) -> drop vertices closer than 0.1 mm, clean with
  close/open, check each lip for pinches and retry with other radii, else glue only with a warning;
- coplanar side faces of the two lip halves -> the upper half 0.1 mm smaller;
- export: faces that collapse into back-to-back pairs after the f32 weld are removed.
The pipeline now warns if any part still has edges used by more than two faces.

Result (P1S-size bed 220 x 220 x 250): 5 parts, 4 cuts, 4 lips, all parts watertight.

## Joint reinforcement in the project 3MF (`--joint-infill`, `--joint-walls`, `--shell`)
Per part and per cut it borders: a box around the cut face (5 mm margin, 15 mm each side of the
plane) trimmed to the part's cell, written as a `modifier_part` volume of the object with
`sparse_infill_density` and `wall_loops` (Bambu Studio / OrcaSlicer `model_settings.config`).
Modifiers follow the part's print rotation. `--shell` = lips + 100% infill + 4 walls.

Tested with the installed slicers (flatpak, CLI), car shell on Bambu Lab A1 mini (10 parts):
- OrcaSlicer 2.5.3 `--info`: every object manifold; `--slice 1`: plate 1 with modifiers
  78.4 g / 2.8 h, without 68.4 g / 2.4 h, so the modifiers apply.
- Bambu Studio 2.9.2 `--slice 1`: exit 0, 60.6 cm3 of filament for plate 1. (With its
  `--export-3mf` option it crashed after writing the G-code.)

## Not done
- Bosses (thickened pads for pins) as an alternative to lips.
- A real car-body test model from the user.
