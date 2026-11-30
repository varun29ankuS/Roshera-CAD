# Faces of each bench part as OCCT (FreeCAD) reads them, for the station-graph
# prototype (station_graph.py): every face's surface kind and the geometry a
# station needs -- a plane's normal and a point on it, the axis and centre of a
# cylinder, cone, sphere or torus, the angular span of a cylinder -- and the
# face's box. Face order is OCCT's, which on the CADGenBench files is our face
# order (station_graph.py checks it against the sheet's radius dimensions).
#
# Usage (freecadcmd takes no script arguments, so the inputs come by env):
#   STATION_RUN=<runs/label> freecadcmd station_faces.py
# writes <run>/<id>/occt_faces.json for every <id>/summary.json in the run.
import glob
import json
import math
import os

import FreeCAD  # noqa: F401
import Part

RUN = os.environ["STATION_RUN"]


def vec(v):
    return [v.x, v.y, v.z]


def box(shape):
    try:
        b = shape.optimalBoundingBox()
    except Exception:
        b = shape.BoundBox
    return [[b.XMin, b.YMin, b.ZMin], [b.XMax, b.YMax, b.ZMax]]


def face_record(index, face):
    s = face.Surface
    kind = type(s).__name__
    rec = {"index": index, "kind": kind, "area": face.Area, "box": box(face)}
    try:
        u0, u1, v0, v1 = face.ParameterRange
        rec["uv"] = [u0, u1, v0, v1]
    except Exception:
        pass
    if kind == "Plane":
        rec["normal"] = vec(s.Axis)
        rec["point"] = vec(s.Position)
    elif kind == "Cylinder":
        rec.update({"axis": vec(s.Axis), "centre": vec(s.Center), "radius": s.Radius})
    elif kind == "Cone":
        rec.update(
            {
                "axis": vec(s.Axis),
                "centre": vec(s.Apex),
                "semi_angle_deg": math.degrees(s.SemiAngle),
            }
        )
    elif kind == "Sphere":
        rec.update({"centre": vec(s.Center), "radius": s.Radius})
    elif kind == "Toroid":
        rec.update(
            {
                "axis": vec(s.Axis),
                "centre": vec(s.Center),
                "major": s.MajorRadius,
                "minor": s.MinorRadius,
            }
        )
    return rec


for summary in sorted(glob.glob(os.path.join(RUN, "*", "summary.json"))):
    part_dir = os.path.dirname(summary)
    with open(summary, encoding="utf-8") as fh:
        step = json.load(fh).get("step")
    out = {"step": step, "ok": False}
    try:
        shape = Part.read(step)
        out.update(
            {
                "ok": True,
                "box": box(shape),
                "faces": [face_record(i, f) for i, f in enumerate(shape.Faces)],
            }
        )
    except Exception as err:
        out["error"] = str(err)
    with open(os.path.join(part_dir, "occt_faces.json"), "w", encoding="utf-8") as fh:
        json.dump(out, fh)
    print(os.path.basename(part_dir), "ok" if out["ok"] else out.get("error"))
