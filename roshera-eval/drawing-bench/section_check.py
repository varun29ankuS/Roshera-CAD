"""Compare section areas with FreeCAD (OCCT), cut by cut.

Run under freecadcmd, one part per process:

  SECTION_IN=<probe.json> SECTION_OUT=<check.json> freecadcmd section_check.py

`probe.json` is written by the export-engine example `section_probe`: the
planes it cut one STEP file on, and the area it got (or its refusal). Each
plane is cut again here on the same file's largest solid, in two ways -- the
wires of `slice` filled as nested faces, and the common of the solid with a
large plane face -- so a disagreement between OCCT and itself is seen and not
charged to us.
"""
import json
import os

import FreeCAD
import Part


def slice_area(solid, o, n):
    d = o.dot(n)
    wires = solid.slice(n, d)
    if not wires:
        return 0.0
    if not all(w.isClosed() for w in wires):
        return None
    return abs(Part.makeFace(wires, "Part::FaceMakerBullseye").Area)


def common_area(solid, o, n):
    r = 2.0 * solid.BoundBox.DiagonalLength + 10.0
    c = solid.BoundBox.Center
    at = c - n * (c - o).dot(n)
    face = Part.makePlane(r, r, at, n)
    face.translate(face.BoundBox.Center.negative() + at)
    return solid.common(face).Area


def attempt(f, *a):
    try:
        return f(*a)
    except Exception:  # OCCT's failure is a result here, not ours to hide
        return None


def main():
    with open(os.environ["SECTION_IN"], encoding="utf-8") as f:
        doc = json.load(f)
    shape = Part.Shape()
    shape.read(doc["step"])
    solids = shape.Solids
    solid = max(solids, key=lambda s: len(s.Faces))
    for cut in doc["cuts"]:
        o, n = FreeCAD.Vector(*cut["o"]), FreeCAD.Vector(*cut["n"])
        n.normalize()
        cut["occt_slice"] = attempt(slice_area, solid, o, n)
        cut["occt_common"] = attempt(common_area, solid, o, n)
    doc["occt_solids"] = len(solids)
    doc["occt_faces"] = len(solid.Faces)
    with open(os.environ["SECTION_OUT"], "w", encoding="utf-8") as f:
        json.dump(doc, f)


main()
