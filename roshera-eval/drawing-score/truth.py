#!/usr/bin/env python3
"""What the part IS, read from the STEP by OCCT alone. Nothing here reads a Roshera file.

    python truth.py <part.step> [--out truth.json] [--final]

Everything is in the STEP's own axes, millimetres. Output:

  bbox      [[x0,y0,z0],[x1,y1,z1]]
  planes    square planes: {id, axis, at, n, area}
  inclined  planes parallel to exactly one axis w: {id, w, n:[a,b], d, area}
  cyls      cylinders along an axis: {id, w, c:[a,b], r, concave, span, z:[lo,hi], full}
  cones     cones along an axis: {id, w, c, half_deg, concave, ends:[[z,r],..]}
  blends    tori / spheres / rolled cylinders: {id, kind, r}
  corners   straight edges along w between two prismatic faces: {w, p:[a,b], f:[id,id], tangent}
  sharps    where two faces joined by a rolled corner would meet: {w, p, f}
  holes     coaxial stacks of full concave cylinders and cones: {id, w, c, steps, thru, open}
  unread    faces this reader does not describe: {id, type, area}. They make checks "not measured".

(a,b) are the two axes after w in cyclic order: w=Z -> (X,Y), w=X -> (Y,Z), w=Y -> (Z,X).
"""
import json, math, os, sys
import guard

EPS = 1e-4
OTHER = {0: (1, 2), 1: (2, 0), 2: (0, 1)}


def _axis_of(v, tol=1e-6):
    for i in range(3):
        if abs(abs(v[i]) - 1) < tol:
            return i
    return None


def read(step, final=False):
    guard.allow(step=step, final=final)
    from OCP.STEPControl import STEPControl_Reader
    from OCP.IFSelect import IFSelect_RetDone
    r = STEPControl_Reader()
    if r.ReadFile(step) != IFSelect_RetDone:
        raise ValueError("OCCT could not read " + step)
    r.TransferRoots()
    return from_shape(r.OneShape())


def from_shape(shape):
    from OCP.TopExp import TopExp, TopExp_Explorer
    from OCP.TopAbs import TopAbs_FACE, TopAbs_EDGE, TopAbs_SOLID, TopAbs_REVERSED
    from OCP.TopTools import TopTools_IndexedMapOfShape, TopTools_IndexedDataMapOfShapeListOfShape
    from OCP.TopoDS import TopoDS
    from OCP.BRepAdaptor import BRepAdaptor_Surface, BRepAdaptor_Curve
    from OCP.BRepTools import BRepTools
    from OCP.BRepGProp import BRepGProp
    from OCP.GProp import GProp_GProps
    from OCP.Bnd import Bnd_Box
    from OCP.BRepBndLib import BRepBndLib
    from OCP.GeomAbs import (GeomAbs_Plane, GeomAbs_Cylinder, GeomAbs_Cone, GeomAbs_Torus, GeomAbs_Sphere,
                             GeomAbs_Line, GeomAbs_Circle)
    from OCP.BRepClass3d import BRepClass3d_SolidClassifier
    from OCP.gp import gp_Pnt
    from OCP.TopAbs import TopAbs_IN

    n_solids = 0
    ex = TopExp_Explorer(shape, TopAbs_SOLID)
    while ex.More():
        n_solids += 1
        ex.Next()
    if n_solids == 0:           # a file that holds only a closed skin: make the solid it bounds, to ask inside or outside
        from OCP.BRepBuilderAPI import BRepBuilderAPI_MakeSolid
        from OCP.BRepLib import BRepLib
        from OCP.TopAbs import TopAbs_SHELL
        from OCP.BRep import BRep_Tool
        mk, n_sh = BRepBuilderAPI_MakeSolid(), 0
        ex = TopExp_Explorer(shape, TopAbs_SHELL)
        while ex.More():
            sh = TopoDS.Shell_s(ex.Current())
            if BRep_Tool.IsClosed_s(sh):        # an open skin is a loose construction surface, not the part
                mk.Add(sh)
                n_sh += 1
            ex.Next()
        if n_sh:
            sol = mk.Solid()
            BRepLib.OrientClosedSolid_s(sol)
            shape = sol
    box = Bnd_Box()
    BRepBndLib.AddOptimal_s(shape, box, False, False)
    b = box.Get()
    out = {"solids": n_solids, "bbox": [list(b[:3]), list(b[3:])], "planes": [], "inclined": [], "cyls": [],
           "cones": [], "blends": [], "corners": [], "sharps": [], "holes": [], "unread": []}
    props = GProp_GProps()
    BRepGProp.VolumeProperties_s(shape, props)
    out["volume"] = props.Mass()

    fmap = TopTools_IndexedMapOfShape()
    TopExp.MapShapes_s(shape, TopAbs_FACE, fmap)
    kind = {}
    raw_cyl = {}
    for i in range(1, fmap.Extent() + 1):
        f = TopoDS.Face_s(fmap.FindKey(i))
        s = BRepAdaptor_Surface(f)
        rev = f.Orientation() == TopAbs_REVERSED
        g = GProp_GProps()
        BRepGProp.SurfaceProperties_s(f, g)
        area = g.Mass()
        u0, u1, v0, v1 = BRepTools.UVBounds_s(f)
        t = s.GetType()
        if t == GeomAbs_Plane:
            pl = s.Plane()
            d = pl.Axis().Direction()
            n = [d.X(), d.Y(), d.Z()]
            if not pl.Direct():
                n = [-x for x in n]
            if rev:
                n = [-x for x in n]
            o = pl.Location()
            o = [o.X(), o.Y(), o.Z()]
            ax = _axis_of(n)
            if ax is not None:
                kind[i] = ("plane", {"id": i, "axis": ax, "at": o[ax], "n": round(n[ax]), "area": area})
                out["planes"].append(kind[i][1])
                continue
            w = [k for k in range(3) if abs(n[k]) < 1e-6]
            if len(w) == 1:
                w = w[0]
                a, bb = OTHER[w]
                kind[i] = ("inclined", {"id": i, "w": w, "n": [n[a], n[bb]],
                                        "d": sum(n[k] * o[k] for k in range(3)), "area": area})
                out["inclined"].append(kind[i][1])
                continue
        elif t in (GeomAbs_Cylinder, GeomAbs_Cone):
            q = s.Cylinder() if t == GeomAbs_Cylinder else s.Cone()
            d = q.Axis().Direction()
            ax = _axis_of([d.X(), d.Y(), d.Z()])
            loc = q.Axis().Location()
            loc = [loc.X(), loc.Y(), loc.Z()]
            # the outward normal against the radial direction says bore or boss
            from OCP.gp import gp_Vec
            p, du, dv = gp_Pnt(), gp_Vec(), gp_Vec()
            um, vm = (u0 + u1) / 2, (v0 + v1) / 2
            s.D1(um, vm, p, du, dv)
            nn = du.Crossed(dv)
            if rev:
                nn.Reverse()
            ap = [p.X() - loc[0], p.Y() - loc[1], p.Z() - loc[2]]
            dd = [d.X(), d.Y(), d.Z()]
            along = sum(ap[k] * dd[k] for k in range(3))
            rad = [ap[k] - along * dd[k] for k in range(3)]
            concave = nn.X() * rad[0] + nn.Y() * rad[1] + nn.Z() * rad[2] < 0
            if ax is not None:
                a, bb = OTHER[ax]
                ends = []
                for v in (v0, v1):
                    q1 = s.Value(um, v)
                    z = [q1.X(), q1.Y(), q1.Z()]
                    ends.append([z[ax], math.hypot(z[a] - loc[a], z[bb] - loc[bb])])
                ends.sort()
                if t == GeomAbs_Cylinder:
                    raw_cyl[i] = {"id": i, "ids": [i], "w": ax, "c": [loc[a], loc[bb]], "r": q.Radius(),
                                  "concave": concave, "span": u1 - u0, "z": [ends[0][0], ends[1][0]], "area": area}
                    kind[i] = ("cyl", raw_cyl[i])
                else:
                    kind[i] = ("cone", {"id": i, "w": ax, "c": [loc[a], loc[bb]],
                                        "half_deg": abs(math.degrees(q.SemiAngle())), "concave": concave,
                                        "span": u1 - u0, "ends": ends, "area": area})
                    out["cones"].append(kind[i][1])
                continue
            if t == GeomAbs_Cylinder:
                # A cylinder off the axes: a rolled edge when it is a part turn, else unread.
                if u1 - u0 < math.pi + 0.01:
                    kind[i] = ("blend", {"id": i, "kind": "cyl", "r": q.Radius(), "area": area})
                    out["blends"].append(kind[i][1])
                    continue
        elif t == GeomAbs_Torus:
            kind[i] = ("blend", {"id": i, "kind": "torus", "r": s.Torus().MinorRadius(), "area": area})
            out["blends"].append(kind[i][1])
            continue
        elif t == GeomAbs_Sphere:
            kind[i] = ("blend", {"id": i, "kind": "sphere", "r": s.Sphere().Radius(), "area": area})
            out["blends"].append(kind[i][1])
            continue
        kind[i] = ("unread", {"id": i, "type": str(t).split("_")[-1].rstrip(">").split(":")[0], "area": area})
        out["unread"].append(kind[i][1])

    # One cylinder is often split into two or more faces: merge same axis, radius, side and touching span.
    groups = []
    for c in sorted(raw_cyl.values(), key=lambda c: (c["w"], c["c"], c["r"], c["z"])):
        for g in groups:
            if (g["w"] == c["w"] and g["concave"] == c["concave"] and abs(g["r"] - c["r"]) < EPS
                    and math.dist(g["c"], c["c"]) < EPS and c["z"][0] < g["z"][1] - EPS and g["z"][0] < c["z"][1] - EPS):
                same = abs(g["z"][0] - c["z"][0]) < EPS and abs(g["z"][1] - c["z"][1]) < EPS
                g["ids"] += c["ids"]
                g["span"] = min(2 * math.pi, g["span"] + c["span"]) if same else max(g["span"], c["span"])
                g["z"] = [min(g["z"][0], c["z"][0]), max(g["z"][1], c["z"][1])]
                g["area"] += c["area"]
                break
        else:
            groups.append(dict(c, ids=list(c["ids"])))
    owner = {}
    for g in groups:
        # Area against a whole turn is robust when a cross hole or a slot cuts the wall.
        whole = 2 * math.pi * g["r"] * max(g["z"][1] - g["z"][0], 1e-9)
        g["full"] = g["span"] > 2 * math.pi - 0.02 or g["area"] > 0.9 * whole
        for i in g["ids"]:
            owner[i] = g["id"]
    out["cyls"] = groups
    by_id = {g["id"]: g for g in groups}

    # Edges between two faces.
    emap = TopTools_IndexedDataMapOfShapeListOfShape()
    TopExp.MapShapesAndAncestors_s(shape, TopAbs_EDGE, TopAbs_FACE, emap)
    links = {}
    for i in range(1, emap.Extent() + 1):
        fs = [fmap.FindIndex(x) for x in emap.FindFromIndex(i)]
        fs = sorted(set(fs))
        if len(fs) != 2:
            continue
        c = BRepAdaptor_Curve(TopoDS.Edge_s(emap.FindKey(i)))
        links.setdefault(fs[0], set()).add(fs[1])
        links.setdefault(fs[1], set()).add(fs[0])
        if c.GetType() != GeomAbs_Line:
            continue
        d = c.Line().Direction()
        w = _axis_of([d.X(), d.Y(), d.Z()])
        if w is None:
            continue
        ks = [kind[x][0] for x in fs]
        if any(k not in ("plane", "inclined", "cyl") for k in ks):
            continue
        ok = all((k == "plane" and kind[x][1]["axis"] != w) or (k in ("inclined", "cyl") and kind[x][1]["w"] == w)
                 for k, x in zip(ks, fs))
        if not ok:
            continue
        p = c.Value((c.FirstParameter() + c.LastParameter()) / 2)
        p = [p.X(), p.Y(), p.Z()]
        a, bb = OTHER[w]
        ids = [owner.get(x, x) for x in fs]
        if ids[0] == ids[1]:
            continue
        rec = {"w": w, "p": [p[a], p[bb]], "f": ids, "tangent": _tangent(kind, by_id, ids, w, [p[a], p[bb]])}
        if not any(x["w"] == w and x["f"] == ids and math.dist(x["p"], rec["p"]) < EPS for x in out["corners"]):
            out["corners"].append(rec)

    # Rolled corners: a part-turn cylinder tangent at both its long edges. Its neighbours meet at a "sharp".
    for g in groups:
        cs = [c for c in out["corners"] if g["id"] in c["f"] and c["w"] == g["w"]]
        g["tangent_to"] = sorted({(set(c["f"]) - {g["id"]}).pop() for c in cs if c["tangent"]})
        g["rolled"] = not g["full"] and len(g["tangent_to"]) >= 2
        ends = [c for c in cs if c["tangent"]]
        if len(ends) == 2:
            n1, n2 = [(set(c["f"]) - {g["id"]}).pop() for c in ends]
            s1, s2 = _line(kind, by_id, n1, g["w"]), _line(kind, by_id, n2, g["w"])
            if s1 and s2:
                det = s1[0] * s2[1] - s1[1] * s2[0]
                if abs(det) > 1e-3:
                    out["sharps"].append({"w": g["w"], "p": [(s1[2] * s2[1] - s1[1] * s2[2]) / det,
                                                              (s1[0] * s2[2] - s1[2] * s2[0]) / det],
                                          "f": [n1, n2], "over": g["id"]})

    # Hole stacks: full concave cylinders and full concave cones on one axis, end to end.
    solid_cls = BRepClass3d_SolidClassifier(shape)

    def inside(w, c, z):
        q = [0, 0, 0]
        q[w] = z
        q[OTHER[w][0]], q[OTHER[w][1]] = c
        solid_cls.Perform(gp_Pnt(*q), 1e-6)
        return solid_cls.State() == TopAbs_IN

    # Some files carry loose skins inside a cut (a construction cylinder left in a slot). With no material behind
    # its wall it is not a feature of the part.
    out["stray"] = []
    for g in list(groups):
        if not g["full"]:
            continue
        e = g["r"] + (0.02 if g["concave"] else -0.02)
        hit = sum(inside(g["w"], [g["c"][0] + e * math.cos(q * math.pi / 6), g["c"][1] + e * math.sin(q * math.pi / 6)],
                         g["z"][0] + (g["z"][1] - g["z"][0]) * f) for q in range(12) for f in (.21, .52, .83))
        if hit < 9:                 # of 36 points; a real hole that breaks out keeps far more wall than that
            groups.remove(g)
            out["stray"].append({"id": g["id"], "w": g["w"], "c": g["c"], "r": g["r"]})

    items = [{"w": g["w"], "c": g["c"], "z": g["z"], "cyl": g["id"], "r": g["r"]} for g in groups
             if g["concave"] and g["full"]]
    cone_groups = []
    for k in out["cones"]:
        for g in cone_groups:
            if g["w"] == k["w"] and math.dist(g["c"], k["c"]) < EPS and g["concave"] == k["concave"] and \
                    all(abs(x[0] - y[0]) < EPS and abs(x[1] - y[1]) < EPS for x, y in zip(g["ends"], k["ends"])):
                g["span"] += k["span"]
                g["ids"].append(k["id"])
                g["area"] += k["area"]
                break
        else:
            cone_groups.append(dict(k, ids=[k["id"]]))
    out["cones"] = cone_groups
    for k in cone_groups:
        if k["concave"]:
            items.append({"w": k["w"], "c": k["c"], "z": [k["ends"][0][0], k["ends"][1][0]], "cone": k["id"],
                          "half_deg": k["half_deg"], "ends": k["ends"]})
    lo, hi = out["bbox"]
    used = set()
    for i, it in enumerate(items):
        if i in used or "cyl" not in it:
            continue
        stack, grow = [i], True
        used.add(i)
        while grow:
            grow = False
            for j, jt in enumerate(items):
                if j in used or jt["w"] != it["w"] or math.dist(jt["c"], it["c"]) > EPS:
                    continue
                zlo = min(items[k]["z"][0] for k in stack)
                zhi = max(items[k]["z"][1] for k in stack)
                # one drill through a slot or a pocket leaves two pieces of one hole
                gap = (zhi, jt["z"][0]) if jt["z"][0] > zhi else (jt["z"][1], zlo)
                across = gap[1] > gap[0] and not any(inside(it["w"], it["c"], gap[0] + (gap[1] - gap[0]) * f)
                                                     for f in (.02, .25, .5, .75, .98))
                if abs(jt["z"][0] - zhi) < 1e-3 or abs(jt["z"][1] - zlo) < 1e-3 or (
                        jt["z"][0] < zhi and jt["z"][1] > zlo) or across:
                    stack.append(j)
                    used.add(j)
                    grow = True
        st = sorted((items[k] for k in stack), key=lambda s: s["z"][0])
        zlo, zhi = st[0]["z"][0], max(s["z"][1] for s in st)
        gap = 1e-3
        solid_lo, solid_hi = inside(it["w"], it["c"], zlo - gap), inside(it["w"], it["c"], zhi + gap)
        out["holes"].append({"id": "H%d" % (len(out["holes"]) + 1), "w": it["w"], "c": it["c"],
                             "z": [zlo, zhi], "steps": st, "thru": not solid_lo and not solid_hi,
                             "open": [s for s, blocked in ((-1, solid_lo), (1, solid_hi)) if not blocked]})
    out["n_faces"] = fmap.Extent()
    out["links"] = sorted([a, b2] for a in links for b2 in links[a] if a < b2)
    return out


def _line(kind, cyls, i, w):
    """Face i as n1*a + n2*b = d in the plane across w, or None when it is not a line there."""
    k, f = kind[i]
    a, b = OTHER[w]
    if k == "plane" and f["axis"] in (a, b):
        return (1.0, 0.0, f["at"]) if f["axis"] == a else (0.0, 1.0, f["at"])
    if k == "inclined" and f["w"] == w:
        return (f["n"][0], f["n"][1], f["d"])
    return None


def _tangent(kind, cyls, ids, w, p):
    dirs = []
    for i in ids:
        ln = _line(kind, cyls, i, w) if i in kind else None
        if ln:
            dirs.append(ln[:2])
        else:
            c = cyls.get(i)
            if c is None:
                return False
            dirs.append(((p[0] - c["c"][0]) / c["r"], (p[1] - c["c"][1]) / c["r"]))
    return abs(dirs[0][0] * dirs[1][1] - dirs[0][1] * dirs[1][0]) < 2e-3


def summary(t):
    ax = "XYZ"
    s = ["solids %d faces %d vol %.3f size %s" % (t["solids"], t["n_faces"], t["volume"], " x ".join(
        "%.3f" % (b - a) for a, b in zip(*t["bbox"])))]
    for h in t["holes"]:
        s.append("%s %s c=(%.3f,%.3f) %s open%s  %s" % (h["id"], ax[h["w"]], *h["c"], "THRU" if h["thru"] else "BLIND",
                 h["open"], " | ".join(("O%.3f" % (2 * x["r"]) if "r" in x else "cone %.1f deg O%.2f-%.2f" % (
                     2 * x["half_deg"], 2 * x["ends"][0][1], 2 * x["ends"][1][1])) + " z %.3f..%.3f" % tuple(x["z"])
                     for x in h["steps"])))
    for c in t["cyls"]:
        if not (c["concave"] and c["full"]):
            s.append("cyl%d %s c=(%.3f,%.3f) r=%.3f %s %s z %.3f..%.3f" % (
                c["id"], ax[c["w"]], *c["c"], c["r"], "concave" if c["concave"] else "convex",
                "full" if c["full"] else "rolled" if c["rolled"] else "arc", *c["z"]))
    for i in range(3):
        st = sorted({round(p["at"], 3) for p in t["planes"] if p["axis"] == i})
        s.append("planes %s: %s" % (ax[i], st))
    for p in t["inclined"]:
        s.append("inclined%d along %s angle %.2f" % (p["id"], ax[p["w"]], math.degrees(math.atan2(p["n"][1], p["n"][0]))))
    for c in t["cones"]:
        s.append("cone%d %s half %.2f %s %s" % (c["id"], ax[c["w"]], c["half_deg"], "concave" if c["concave"] else "convex", c["ends"]))
    from collections import Counter
    s.append("blends %s" % dict(Counter((b["kind"], round(b["r"], 3)) for b in t["blends"])))
    s.append("stray %s" % t["stray"])
    s.append("unread %s" % dict(Counter(b["type"] for b in t["unread"])))
    return "\n".join(s)


if __name__ == "__main__":
    a = [x for x in sys.argv[1:] if not x.startswith("--")]
    t = read(a[0], "--final" in sys.argv)
    if "--out" in sys.argv:
        with open(sys.argv[sys.argv.index("--out") + 1], "w", encoding="utf-8") as fh:
            json.dump(t, fh)
    print(summary(t))
