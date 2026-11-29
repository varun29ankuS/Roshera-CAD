# Per-face reading of a STEP part by FreeCAD's OpenCASCADE, written as JSON for
# `oracle_compare` (roshera-backend/export-engine/examples/oracle_compare.rs) to
# hold our own reading against, face by face.
#
# For each face it records what OCCT reads: the surface kind, the trimmed
# area, the box round the face's EDGES (the same box our side computes, so a
# dome bulging past its rim does not upset the match), points that lie on the
# trimmed face (from OCCT's own triangulation of it), and the worst distance
# from the face's edges to its own surface. A B-spline surface also records its
# degrees, pole counts, knots, rationality and periodicity.
#
# Usage (freecadcmd takes no script arguments, so the inputs come by env):
#   ORACLE_STEP=<file.step> ORACLE_OUT=<out.json> [ORACLE_BOP=1] \
#     freecadcmd occt_faces.py
# ORACLE_BOP=1 also runs OCCT's boolean argument check and counts each kind of
# problem it reports. Its vertex and edge SelfIntersect flags are tolerance
# near-touches that fire on parts we certify sound too (CADGenBench 240): only
# a FACE-level SelfIntersect says two faces cross.
import collections
import json
import os

import FreeCAD  # noqa: F401
import Part

STEP = os.environ["ORACLE_STEP"]
OUT = os.environ["ORACLE_OUT"]
BOP = os.environ.get("ORACLE_BOP") == "1"
EDGE_SAMPLES = 16
FACE_SAMPLES = 48
MESH_DEFLECTION = 0.05


def edge_points(face):
    for e in face.Edges:
        if e.Length < 1e-12:
            continue
        a, b = e.ParameterRange
        for k in range(EDGE_SAMPLES + 1):
            yield e, e.valueAt(a + (b - a) * k / EDGE_SAMPLES)


def surface_summary(surf):
    kind = type(surf).__name__
    s = {"kind": kind}
    if kind == "BSplineSurface":
        s.update(
            {
                "degree": [surf.UDegree, surf.VDegree],
                "poles": [surf.NbUPoles, surf.NbVPoles],
                "rational": [surf.isURational(), surf.isVRational()],
                "periodic": [surf.isUPeriodic(), surf.isVPeriodic()],
                "u_knots": list(surf.getUKnots()),
                "u_mults": list(surf.getUMultiplicities()),
                "v_knots": list(surf.getVKnots()),
                "v_mults": list(surf.getVMultiplicities()),
                "bounds": list(surf.bounds()),
            }
        )
    return s


shape = Part.read(STEP)
report = {
    "step": STEP,
    "valid": shape.isValid(),
    "solids": len(shape.Solids),
    "closed_shells": [sh.isClosed() for sh in shape.Shells],
    "volume": shape.Volume,
    "area": shape.Area,
    "faces": [],
}
if BOP:
    try:
        shape.check(True)
        report["bop"] = {}
    except Exception as err:  # FreeCAD raises with the list of problems
        lines = [ln.strip() for ln in str(err).splitlines()[1:] if ln.strip()]
        report["bop"] = dict(collections.Counter(lines))

for index, face in enumerate(shape.Faces):
    surf = face.Surface
    lo = [float("inf")] * 3
    hi = [float("-inf")] * 3
    worst = 0.0
    edge_tol = 0.0
    for e, p in edge_points(face):
        edge_tol = max(edge_tol, e.Tolerance)
        for k, c in enumerate((p.x, p.y, p.z)):
            lo[k] = min(lo[k], c)
            hi[k] = max(hi[k], c)
        try:
            u, v = surf.parameter(p)
            worst = max(worst, surf.value(u, v).distanceToPoint(p))
        except Exception:
            worst = float("inf")
    try:
        points, _ = face.tessellate(MESH_DEFLECTION)
    except Exception:
        points = []
    stride = max(1, len(points) // FACE_SAMPLES)
    samples = [[q.x, q.y, q.z] for q in points[::stride]][:FACE_SAMPLES]
    report["faces"].append(
        {
            "index": index,
            "orientation": face.Orientation,
            "area": face.Area,
            "edge_box": [lo, hi],
            "edge_to_own_surface": worst,
            "edge_tolerance": edge_tol,
            "samples": samples,
            "surface": surface_summary(surf),
        }
    )

with open(OUT, "w") as fh:
    json.dump(report, fh)
