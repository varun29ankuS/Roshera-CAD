# OCCT oracle

FreeCAD's OpenCASCADE reads a STEP part independently of us. When we refuse a part, read it here first. A second kernel's reading separates "the file is broken" from "we read it wrong". The rule (Varun, 2026-11-17): refuse a part only when the file is proven broken.

FreeCAD 1.0 is at `C:\Program Files\FreeCAD 1.0\bin\freecadcmd.exe`. The CADGenBench parts are other people's data. Keep them local; this folder's `.gitignore` keeps them out of git.

## Per-face comparison (start here)

1. **OCCT's reading** of every face: surface kind, area, the box round its edges, points on the trimmed face, the worst distance from its edges to its own surface, and the B-spline definition.
   ```
   $env:ORACLE_STEP = "<part>\output.step"; $env:ORACLE_OUT = "<out>\faces_<part>.json"
   & "C:\Program Files\FreeCAD 1.0\bin\freecadcmd.exe" occt_faces.py
   ```
   Set `ORACLE_BOP=1` to also count OCCT's boolean-argument problems.
2. **Ours against it.** Run from `roshera-backend`:
   ```
   cargo build --release -j 2 -p export-engine --example oracle_compare
   target\release\examples\oracle_compare.exe <part>\output.step <out>\faces_<part>.json [gap_mm]
   ```
   It prints only the faces where the two readings disagree by more than `gap_mm` (default 0.01):
   - OCCT's points lie off OUR surface. The dense check then says whether our surface or our projection is at fault.
   - Our edges lie farther from our surface than OCCT's lie from its own.
   - Faces only one side has.

   Faces are paired by the box round their edges. On CADGenBench files our face ids match OCCT's face order, but the tool does not rely on that.

   OCCT's edge points are placed by deflection (0.005 mm), not at a fixed count. The first version took 17 evenly spaced points per edge. On 238's 1612 mm helical edges those fell in one quadrant, so face 359's box came out 16 mm too small and looked like an edge we read wrongly. It was not.

## Reading OCCT's own checks

- `isValid()` (BRepCheck) passing does not test whether faces cross.
- **BOP check, vertex and edge `SelfIntersect`:** tolerance near-touches. They fire on parts we certify sound too (240: 30 of them), so they prove nothing.
- **BOP check, face-level `SelfIntersect`:** two faces cross. On 2026-11-29 none of the 13 parts checked had one.
- **`InvalidCurveOnSurface`:** fires on nearly every part (even 101). It is noise here.
- These files were written by OCCT 7.9, so OCCT reading them is home ground. On files from other CAD systems it is a second opinion, not the truth. On part 231, OCCT's own Bezier curve lies 0.022 mm off its torus.

## Older tools

- `occt_check.py` (`OCCT_STEP=<file>`) prints validity, volume and the worst edge-to-face gaps.
- `inv.ps1` runs the inventory loop over the corpus.
