#!/usr/bin/env python3
"""Station-graph prototype: is a drawing fully dimensioned, axis by axis?

Implements the read-only diagnostic of the vault spec
specs/2026-11-29-drawing-station-completeness.md on a finished bench run,
outside the kernel, to measure it before it is built:

- STATIONS per principal axis come from the part's faces as OCCT reads them
  (station_faces.py -> <run>/<id>/occt_faces.json): planes square to the axis,
  axes of cylinders/cones/tori/spheres perpendicular to it, and the box ends.
- EDGES come from the sheet's inked linear dimensions (dims.json): each end of
  a dimension, mapped from its view into model coordinates, must land on a
  station. A view's two directions are fitted to model axes from the data.
  Hole-table rows and PCDs add edges too.
- Per axis, union-find gives the components. A component without the box's
  minimum station (the synthetic origin) is UNLOCATED; each edge beyond a
  spanning forest closes one REDUNDANT cycle.

Then it validates itself against the 7 reference drawings: every reference
linear dimension is looked up as a station pair, and classified as joined by
our sheet already, across two components (the graph would ask for it), or not
a station pair -- next to the same classification of nearby random values
(the chance baseline).

usage: station_graph.py runs/final-1126 [--json out.json]
"""

import argparse
import bisect
import collections
import glob
import json
import math
import os
import random
import re

AXES = "XYZ"
MERGE = 1e-6  # stations merge within the kernel's linear tolerance (mm)
BOX_EPS = 1e-4  # a box end coincides with a station
SNAP = 2e-3  # a dimension end lands on a station (view coordinates carry noise)
SQUARE = 1e-9  # a plane is square to e_k when |n.e_k| >= 1 - SQUARE
ON_AXIS = 1e-6  # a feature axis lies along e_k when |a.e_k| >= 1 - ON_AXIS
LINEAR = ("extent", "length", "position", "location", "pitch")
GATE = 0.95  # face-order agreement below which a part is not analysed
REF_TOL = 0.01  # reference values are printed: match station pairs to this


def load(path):
    with open(path, encoding="utf-8") as fh:
        return json.load(fh)


def unit(v):
    n = math.sqrt(sum(c * c for c in v))
    return [c / n for c in v] if n > 0 else list(v)


# ---------------------------------------------------------------- face order


def radii(face):
    k = face["kind"]
    if k in ("Cylinder", "Sphere"):
        return [face["radius"]]
    if k == "Toroid":
        return [face["minor"], face["major"]]
    return None  # not checkable


def face_order_check(inked, faces, box):
    """How many sheet callouts agree with OCCT's face at the same index."""
    agree = total = unchecked = 0
    bad = []
    for d in inked:
        if d["kind"] not in ("diameter", "radius", "fillet"):
            continue
        want = d["value"] / 2 if d["kind"] == "diameter" else d["value"]
        for f in d["faces"]:
            if f >= len(faces):
                total += 1
                bad.append((d["label"], f, "no such face"))
                continue
            r = radii(faces[f])
            if r is None:
                unchecked += 1
                continue
            total += 1
            if any(abs(x - want) <= 2e-3 + 1e-6 * want for x in r):
                agree += 1
            else:
                bad.append((d["label"], f, faces[f]["kind"], [round(x, 4) for x in r]))
    spans = [box[1][k] - box[0][k] for k in range(3)]
    for d in inked:
        if d["kind"] == "extent":
            total += 1
            # Our extents come from sampled boxes, a few um short of OCCT's exact
            # box where the extreme lies on a curved face (102, 110).
            if any(abs(s - d["value"]) <= 1e-2 for s in spans):
                agree += 1
            else:
                bad.append((d["label"], "extent", [round(s, 3) for s in spans]))
    return agree, total, unchecked, bad


# ----------------------------------------------------------------- stations


def build_stations(faces, box, roles_by_face):
    """Per axis: sorted stations {offset, faces, kinds, synthetic}; and each
    face's status (station / blend / chamfer / angled / off_axis / not_analytic)."""
    raw = {k: [] for k in range(3)}
    tangents = []
    status = {}
    for f in faces:
        i, kind = f["index"], f["kind"]
        roles = roles_by_face.get(i, set())
        locating = bool(roles & {"linear", "pcd", "hole_table"})
        if kind == "Plane":
            n = unit(f["normal"])
            ks = [k for k in range(3) if abs(n[k]) >= 1 - SQUARE]
            if ks:
                raw[ks[0]].append((f["point"][ks[0]], i, "plane"))
                status[i] = "station"
            elif "chamfer" in roles:
                status[i] = "chamfer"
            else:
                status[i] = "angled"
        elif kind in ("Cylinder", "Cone", "Toroid"):
            a = unit(f["axis"])
            along = [k for k in range(3) if abs(a[k]) >= 1 - ON_AXIS]
            if not along:
                status[i] = "off_axis"
                continue
            span = (f["uv"][1] - f["uv"][0]) if "uv" in f else 2 * math.pi
            # A blend: under half a turn (or a torus, or a sphere) and located by
            # nothing but its radius. Its axis follows from the faces it blends.
            if (kind == "Toroid" or span < math.pi - 1e-6) and not locating:
                status[i] = "blend"
                continue
            for k in range(3):
                if k != along[0]:
                    raw[k].append((f["centre"][k], i, kind.lower()))
                    if kind == "Cylinder":
                        # A drawing dimensions to a cylinder's tangent line too
                        # (104: "50.6" to the top of a pipe). The tangent is a
                        # station tied to the axis by the diameter.
                        c, r = f["centre"][k], f["radius"]
                        for t, edge in ((c - r, f["box"][0][k]), (c + r, f["box"][1][k])):
                            if abs(edge - t) <= 1e-3:
                                raw[k].append((t, i, "tangent"))
                                tangents.append((k, c, t, i))
            status[i] = "station"
        elif kind == "Sphere":
            if not locating:
                status[i] = "blend"
                continue
            for k in range(3):
                raw[k].append((f["centre"][k], i, "sphere"))
            status[i] = "station"
        else:
            status[i] = "not_analytic"
    stations = {}
    for k in range(3):
        st = []
        for off, face, kind in sorted(raw[k]):
            if st and off - st[-1]["offset"] <= MERGE:
                st[-1]["faces"].add(face)
                st[-1]["kinds"].add(kind)
            else:
                st.append({"offset": off, "faces": {face}, "kinds": {kind}, "synthetic": False})
        for end, name in ((box[0][k], "min"), (box[1][k], "max")):
            hit = [s for s in st if abs(s["offset"] - end) <= BOX_EPS]
            if hit:
                hit[0]["kinds"].add("box_" + name)
            else:
                st.append({"offset": end, "faces": set(), "kinds": {"box_" + name}, "synthetic": True})
        st.sort(key=lambda s: s["offset"])
        stations[k] = st
    implicit = []  # (k, axis station, tangent station, face): joined by the diameter
    for k, c, t, face in tangents:
        i, j = nearest(stations[k], c, MERGE * 10), nearest(stations[k], t, MERGE * 10)
        if i is not None and j is not None and i != j:
            implicit.append((k, i, j, face))
    return stations, status, implicit


def nearest(st, x, tol):
    offs = [s["offset"] for s in st]
    j = bisect.bisect_left(offs, x)
    best = None
    for c in (j - 1, j):
        if 0 <= c < len(st) and abs(offs[c] - x) <= tol:
            if best is None or abs(offs[c] - x) < abs(offs[best] - x):
                best = c
    return best


def box_station(st, which):
    for i, s in enumerate(st):
        if "box_" + which in s["kinds"]:
            return i
    return None


# -------------------------------------------------------------- view fitting


def direction(dim):
    """0 for a horizontal dimension, 1 for a vertical one, None if aligned."""
    a, b = dim["a"], dim["b"]
    dx, dy = abs(a[0] - b[0]), abs(a[1] - b[1])
    if dy <= 1e-6 * max(1.0, dx) and dx > 1e-9:
        return 0
    if dx <= 1e-6 * max(1.0, dy) and dy > 1e-9:
        return 1
    return None


def fit_view(dims, stations, box=None):
    """Fit each view direction to a model axis: model = sigma * w + t.
    Votes: every dimension end against every station of every axis. An
    extent in that direction is drawn exactly from box end to box end, so
    when the view has one, only fits that put it there are kept."""
    fits = {}
    for d in (0, 1):
        ends = []
        allowed = None
        for x in dims:
            if x["kind"] in LINEAR and direction(x) == d:
                ends += [x["a"][d], x["b"][d]]
                if x["kind"] == "extent" and box is not None and allowed is None:
                    lo, hi = sorted((x["a"][d], x["b"][d]))
                    allowed = set()
                    for k in range(3):
                        if abs((hi - lo) - (box[1][k] - box[0][k])) <= 1e-2:
                            allowed.add((k, 1, round(box[0][k] - lo, 3)))
                            allowed.add((k, -1, round(box[0][k] + hi, 3)))
        if not ends:
            continue
        votes = collections.Counter()
        for k in range(3):
            offs = [s["offset"] for s in stations[k]]
            for sigma in (1, -1):
                for w in ends:
                    for o in offs:
                        votes[(k, sigma, round(o - sigma * w, 3))] += 1
        if allowed:
            for key in allowed:
                votes[key] += 1000
        # A part symmetric about its centre fits a view either way round; only
        # the right way puts a dimension's drawn end on a station of one of
        # ITS OWN faces.
        keys = list(allowed) if allowed else [kv[0] for kv in votes.most_common(60)]
        for key in keys:
            k, sigma, t = key
            st = stations[k]
            for x in dims:
                if x["kind"] in LINEAR and direction(x) == d and x["faces"]:
                    want = set(x["faces"])
                    for w in (x["a"][d], x["b"][d]):
                        j = nearest(st, sigma * w + t, SNAP)
                        if j is not None and st[j]["faces"] & want:
                            votes[key] += 10
        ranked = [kv for kv in votes.most_common() if kv[0] in set(keys)]
        fits[d] = ranked
    # the two directions must map to different axes: best compatible pair
    best = None
    h = fits.get(0, [])[:40]
    v = fits.get(1, [])[:40]
    if h and v:
        for kh, nh in h:
            for kv, nv in v:
                if kh[0] != kv[0] and (best is None or nh + nv > best[0]):
                    best = (nh + nv, kh, kv)
        return {0: best[1], 1: best[2]} if best else {}
    if h:
        return {0: h[0][0]}
    if v:
        return {1: v[0][0]}
    return {}


# --------------------------------------------------------------- union-find


class DSU:
    def __init__(self, n):
        self.p = list(range(n))

    def find(self, x):
        while self.p[x] != x:
            self.p[x] = self.p[self.p[x]]
            x = self.p[x]
        return x

    def union(self, a, b):
        ra, rb = self.find(a), self.find(b)
        if ra == rb:
            return False
        self.p[ra] = rb
        return True


# ------------------------------------------------------------------ one part


def number(text):
    m = re.search(r"-?\d+(?:\.\d+)?", text or "")
    return float(m.group()) if m else None


def analyse(part_dir, symmetry=False):
    pid = os.path.basename(part_dir)
    summary = load(os.path.join(part_dir, "summary.json"))
    occt = load(os.path.join(part_dir, "occt_faces.json"))
    dims_doc = load(os.path.join(part_dir, "dims.json"))
    sheet = summary.get("sheet") or {}
    inked = sheet.get("inked", [])
    out = {"id": pid, "complete": (summary.get("certificate") or {}).get("complete")}
    if not occt.get("ok"):
        out["skipped"] = "OCCT could not read the part"
        return out
    faces, box = occt["faces"], occt["box"]
    callouts = [d for d in inked if d["kind"] in ("radius", "fillet") and d["faces"]]
    inch = [d for d in callouts if d["faces"][0] < len(faces) and radii(faces[d["faces"][0]])]
    if inch and all(
        any(abs(r - 25.4 * d["value"]) <= 2e-3 * 25.4 for r in radii(faces[d["faces"][0]])) for d in inch
    ):
        out["skipped"] = "our model holds the file's inch numbers; OCCT reads millimetres (sheet unit says mm)"
        return out
    agree, total, unchecked, bad = face_order_check(inked, faces, box)
    out["face_order"] = {"agree": agree, "total": total, "unchecked": unchecked, "bad": bad[:5]}
    ours = (summary.get("solid") or {}).get("faces")
    if ours != len(faces) or (total and agree / total < GATE):
        out["skipped"] = f"face order not ours (faces {ours} vs OCCT {len(faces)}, {agree}/{total} callouts agree)"
        return out

    placed = {x["id"] for x in dims_doc.get("placed", [])}
    views = []
    roles = collections.defaultdict(set)
    for v in dims_doc.get("views", []):
        ds = [x for x in v.get("dimensions", []) if x["id"] in placed]
        views.append((v["name"], ds))
        for x in ds:
            role = "linear" if x["kind"] in LINEAR else x["kind"]
            for f in x["faces"]:
                roles[f].add(role)

    # hole-table rows: cylinders of the row's diameter, located on two axes
    holes = sheet.get("hole_table", [])
    stations, status, _ = build_stations(faces, box, roles)  # first pass: roles without the table
    hole_edges, hole_unresolved = hole_table_edges(holes, faces, stations, box, status)
    for _, _, f in hole_edges:
        roles[f].add("hole_table")
    stations, status, implicit = build_stations(faces, box, roles)
    hole_edges, hole_unresolved = hole_table_edges(holes, faces, stations, box, status)

    edges = {k: [] for k in range(3)}  # (i, j, dim id, kind)
    # Per inked linear dimension: (view, axis or None, station pair or None,
    # how it resolved or why not). Read by score_marks.py.
    per_dim = {}
    unresolved = collections.Counter()
    resolved_by = collections.Counter()
    placement = [0, 0]  # drawn ends on the resolved stations / elsewhere
    misplaced = []
    end_on_own_face = [0, 0]
    for name, ds in views:
        fit = fit_view(ds, stations, box)
        for x in ds:
            if x["kind"] == "pcd":
                continue
            if x["kind"] not in LINEAR:
                continue
            d = direction(x)
            if d is None:
                unresolved["aligned (not along a view axis)"] += 1
                per_dim[x["id"]] = (name, None, None, "aligned (not along a view axis)")
                continue
            if d not in fit:
                unresolved["view direction not fitted"] += 1
                per_dim[x["id"]] = (name, None, None, "view direction not fitted")
                continue
            k, sigma, t = fit[d]
            ma, mb = sigma * x["a"][d] + t, sigma * x["b"][d] + t
            value = abs(x["b"][d] - x["a"][d])
            st = stations[k]
            pair, how = resolve_ends(x, k, st, faces, box, ma, mb, value)
            per_dim[x["id"]] = (name, k, pair, how)
            if pair is None:
                unresolved[how] += 1
                continue
            ia, ib = pair
            resolved_by[how] += 1
            oa, ob = st[ia]["offset"], st[ib]["offset"]
            off = min(max(abs(oa - ma), abs(ob - mb)), max(abs(oa - mb), abs(ob - ma)))
            if off <= 0.1 or how == "from another station":
                placement[0] += 1
            else:
                placement[1] += 1
                misplaced.append((name, x["id"], x["kind"], x["label"], round(off, 3), how))
            if x["faces"]:
                end_on_own_face[1] += 1
                if set(x["faces"]) & (st[ia]["faces"] | st[ib]["faces"]):
                    end_on_own_face[0] += 1
            edges[k].append((ia, ib, x["id"], x["kind"]))
            if symmetry:
                mid = nearest(st, 0.5 * (st[ia]["offset"] + st[ib]["offset"]), SNAP)
                if mid is not None and mid not in (ia, ib) and not st[mid]["synthetic"]:
                    edges[k].append((mid, ia, x["id"] + "/sym", "symmetry"))
    for k, i, j, face in implicit:
        edges[k].append((i, j, f"diameter of face {face}", "tangent"))
    for k, i, j, did in hole_edges_as_pairs(hole_edges, stations, box):
        edges[k].append((i, j, did, "hole_table"))
    unresolved.update(hole_unresolved)
    polar = pcd_edges(views, faces, stations)
    for k, i, j, did in polar:
        edges[k].append((i, j, did, "pcd"))

    axes = []
    for k in range(3):
        st = stations[k]
        # Connectivity counts every edge; redundancy only the sheet's own
        # statements. A tangent tied to its axis by the diameter is structure:
        # a hole split into two faces, or a hole tangent to a wall, closes a
        # loop through it without the sheet saying anything twice.
        dsu = DSU(len(st))
        for i, j, did, kind in edges[k]:
            dsu.union(i, j)
        stated = DSU(len(st))
        tree = collections.defaultdict(list)
        redundant = []
        for i, j, did, kind in edges[k]:
            if kind == "tangent":
                continue
            if stated.union(i, j):
                tree[i].append((j, did))
                tree[j].append((i, did))
            else:
                redundant.append((did, cycle(tree, i, j) + [did]))
        origin = box_station(st, "min")
        comps = collections.defaultdict(list)
        for i in range(len(st)):
            comps[dsu.find(i)].append(i)
        missing = []
        for root, members in comps.items():
            if dsu.find(origin) == root:
                continue
            fs = sorted(set().union(*(st[i]["faces"] for i in members)))
            if not fs:
                continue  # only synthetic box ends
            missing.append(
                {
                    "offsets": [round(st[i]["offset"] - st[origin]["offset"], 4) for i in members],
                    "faces": fs[:8],
                }
            )
        axes.append(
            {
                "axis": AXES[k],
                "stations": sum(1 for s in st if not s["synthetic"]),
                "components": len(comps),
                "edges": len(edges[k]),
                "missing": missing,
                "redundant": redundant,
                "comp_of": [dsu.find(i) for i in range(len(st))],
            }
        )
    counts = collections.Counter(status.values())
    out.update(
        {
            "axes": axes,
            "stations": stations,
            "edges": edges,
            "per_dim": per_dim,
            "unresolved": dict(unresolved),
            "resolved_by": dict(resolved_by),
            "placement": placement,
            "misplaced": misplaced,
            "end_on_own_face": end_on_own_face,
            "status": dict(counts),
            "polar_edges": len(polar),
            "hole_rows": len(holes),
            "hole_rows_located": len({did for _, _, did in hole_edges}),
        }
    )
    return out


def resolve_ends(x, k, st, faces, box, ma, mb, value, tol=1e-3):
    """The two stations a linear dimension joins on axis k, resolved through
    its faces and its value (the spec's preferred path); the drawn ends only
    break ties. Returns ((i, j), how) or (None, why)."""
    if x["kind"] == "extent" or not x["faces"]:
        if x["kind"] == "extent" and abs(value - (box[1][k] - box[0][k])) <= 1e-2:
            return (box_station(st, "min"), box_station(st, "max")), "extent"
        ia, ib = nearest(st, ma, SNAP), nearest(st, mb, SNAP)
        if ia is None or ib is None or ia == ib:
            return None, "no faces, and a drawn end is not a station"
        return (ia, ib), "drawn ends"
    want = set(x["faces"])
    own = {i for i, s in enumerate(st) if s["faces"] & want}
    ends = set(own)
    for f in x["faces"]:
        if f < len(faces):
            b = faces[f]["box"]
            for e in (b[0][k], b[1][k]):
                j = nearest(st, e, SNAP)
                if j is not None:
                    ends.add(j)
    offs = [s["offset"] for s in st]
    cands = []
    for i in sorted(ends):
        for target in (offs[i] + value, offs[i] - value):
            j = nearest(st, target, tol)
            if j is None or j == i:
                continue
            if j in ends:
                tier = 0
            elif st[j]["kinds"] & {"box_min", "box_max"}:
                tier = 1
            else:
                tier = 2
            dist = min(abs(offs[i] - ma) + abs(offs[j] - mb), abs(offs[i] - mb) + abs(offs[j] - ma))
            cands.append((tier, dist, i, j))
    if not cands:
        # A position measured from the box end: our sheet's box is sampled and
        # can sit a few um short of the exact extreme on a curved face (122:
        # "37.49" from z = -12.493, the exact box end being -12.5).
        for i in sorted(own or ends):
            for which in ("min", "max"):
                j = box_station(st, which)
                if j is not None and j != i and abs(abs(offs[i] - offs[j]) - value) <= 2e-2:
                    dist = min(abs(offs[i] - ma) + abs(offs[j] - mb), abs(offs[i] - mb) + abs(offs[j] - ma))
                    cands.append((4, dist, i, j))
    if not cands:
        # A length is often stated between the planes a feature runs between,
        # past the blend or chamfer at its end (104: "50.6" from z = 0 to the
        # plane at -50.6 over a cylinder face 48.6 long). Look a little past
        # each end of the faces along k for that pair.
        reach = min(6.0, max(1.0, 0.25 * value))
        near = set()
        for f in x["faces"]:
            if f < len(faces):
                lo, hi = faces[f]["box"][0][k], faces[f]["box"][1][k]
                for i, o in enumerate(offs):
                    if lo - reach - SNAP <= o <= lo + SNAP or hi - SNAP <= o <= hi + reach + SNAP:
                        near.add(i)
        for i in sorted(near):
            j = nearest(st, offs[i] + value, tol)
            if j is not None and j != i and j in near:
                dist = min(abs(offs[i] - ma) + abs(offs[j] - mb), abs(offs[i] - mb) + abs(offs[j] - ma))
                cands.append((3, dist, i, j))
    if not cands:
        if x["kind"] in ("position", "location") and not own:
            return None, "positions a face with no station on this axis (blend or off-axis)"
        lims = [(faces[f]["box"][0][k], faces[f]["box"][1][k]) for f in x["faces"] if f < len(faces)]
        on_face = all(any(min(abs(m - lo), abs(m - hi)) <= SNAP for lo, hi in lims) for m in (ma, mb))
        if x["kind"] == "length" and on_face:
            return None, "sizes a face to its own edge, where no station is (a blend's edge)"
        return None, "no station pair at its value, drawn off its faces"
    cands.sort()
    tier, _, i, j = cands[0]
    how = ("own faces", "from a box end", "from another station", "past a blend", "from a box end (sampled box)")
    return (i, j), how[tier]


def cycle(tree, a, b):
    """Dimension ids on the tree path from a to b (BFS)."""
    prev = {a: None}
    queue = collections.deque([a])
    while queue:
        x = queue.popleft()
        if x == b:
            break
        for y, did in tree[x]:
            if y not in prev:
                prev[y] = (x, did)
                queue.append(y)
    path = []
    x = b
    while x in prev and prev[x] is not None:
        x, did = prev[x]
        path.append(did)
    return path


def hole_table_edges(holes, faces, stations, box, status):
    """Match each hole-table row to a cylinder of its diameter whose axis
    stations sit at the row's x, y from a box corner. One table can hold holes
    drilled along different axes, so each row is matched under every
    convention (two axes, a corner on each); the convention that matches the
    most rows is preferred, and a row it misses takes the one other convention
    under which exactly one hole fits. Returns [(row tag, axes, face)]."""
    if not holes:
        return [], collections.Counter()
    cands = []
    for f in faces:
        if f["kind"] == "Cylinder" and status.get(f["index"]) in ("station", "blend"):
            a = unit(f["axis"])
            along = [k for k in range(3) if abs(a[k]) >= 1 - ON_AXIS]
            if along:
                cands.append((f, along[0]))
    conventions = [
        (kx, ky, cx, cy) for kx in range(3) for ky in range(3) if kx != ky for cx in (0, 1) for cy in (0, 1)
    ]
    matches = []  # per row: {convention: [faces]}
    for row in holes:
        x, y = number(row.get("x")), number(row.get("y"))
        r = (row.get("diameter_mm") or 0) / 2
        per = collections.defaultdict(list)
        if x is not None and y is not None:
            for conv in conventions:
                kx, ky, cx, cy = conv
                for f, along in cands:
                    if along in (kx, ky) or abs(f["radius"] - r) > 2e-3:
                        continue
                    fx = abs(f["centre"][kx] - box[cx][kx])
                    fy = abs(f["centre"][ky] - box[cy][ky])
                    if abs(fx - x) <= 6e-3 and abs(fy - y) <= 6e-3:
                        per[conv].append(f["index"])
        matches.append((row.get("tag"), per))
    tally = collections.Counter(conv for _, per in matches for conv in per)
    best_conv = tally.most_common(1)[0][0] if tally else None
    got = []
    for tag, per in matches:
        if best_conv in per:
            got.append((tag, best_conv, per[best_conv][0]))
            continue
        single = [(conv, fs[0]) for conv, fs in per.items() if len(set(fs)) == 1]
        if len(single) == 1:
            got.append((tag, single[0][0], single[0][1]))
    unresolved = collections.Counter()
    matched = {tag for tag, _, _ in got}
    for row in holes:
        if row.get("tag") in matched:
            continue
        r = (row.get("diameter_mm") or 0) / 2
        same = [f for f in faces if f["kind"] == "Cylinder" and abs(f["radius"] - r) <= 2e-3]
        on_axis = [f for f in same if any(abs(c) >= 1 - ON_AXIS for c in unit(f["axis"]))]
        if number(row.get("x")) is None or number(row.get("y")) is None:
            unresolved["hole-table row prints no x or y"] += 1
        elif same and not on_axis:
            unresolved["hole-table row for an off-axis hole (not covered)"] += 1
        else:
            unresolved["hole-table row not matched"] += 1
    return got, unresolved


def hole_edges_as_pairs(hole_edges, stations, box):
    out = []
    for tag, (kx, ky, cx, cy), face in hole_edges:
        for k, c in ((kx, cx), (ky, cy)):
            st = stations[k]
            j = next((n for n, s in enumerate(st) if face in s["faces"]), None)
            o = box_station(st, "min" if c == 0 else "max")
            if j is not None and o is not None and j != o:
                out.append((k, o, j, f"hole {tag}"))
    return out


def pcd_edges(views, faces, stations):
    """A PCD locates its members from the circle's centre, polar-wise
    (the clocking is assumed implied by an equal spacing)."""
    out = []
    for _, ds in views:
        for x in ds:
            if x["kind"] != "pcd":
                continue
            members = [faces[f] for f in x["faces"] if f < len(faces) and faces[f]["kind"] == "Cylinder"]
            if not members:
                continue
            a = unit(members[0]["axis"])
            along = [k for k in range(3) if abs(a[k]) >= 1 - ON_AXIS]
            if not along:
                continue
            for k in range(3):
                if k == along[0]:
                    continue
                st = stations[k]
                centre = sum(m["centre"][k] for m in members) / len(members)
                c = nearest(st, centre, SNAP)
                if c is None:
                    continue
                for m in members:
                    j = next((n for n, s in enumerate(st) if m["index"] in s["faces"]), None)
                    if j is not None and j != c:
                        out.append((k, c, j, x["id"]))
    return out


# --------------------------------------------------------------- validation


def classify(value, res, tol):
    """Where a reference linear dimension of `value` sits in our graph: the
    station pairs it could be, and whether any of them touches a station our
    sheet leaves unlocated. Returns (class, number of pairs)."""
    pairs = set()
    asks = False
    for ax in res["axes"]:
        k = AXES.index(ax["axis"])
        st = res["stations"][k]
        origin = ax["comp_of"][box_station(st, "min")]
        for i, s in enumerate(st):
            j = nearest(st, s["offset"] + value, tol)
            if j is not None and j != i:
                pairs.add((k, i, j))
                if ax["comp_of"][i] != origin or ax["comp_of"][j] != origin:
                    asks = True
    if not pairs:
        return "no station pair", 0
    return ("graph asks for it" if asks else "located another way"), len(pairs)


def validate(results, bench, seed=7, trials=30):
    rnd = random.Random(seed)
    rows = []
    for pid in ("101", "102", "107", "110", "114", "125", "130"):
        res = results.get(pid)
        if not res or "axes" not in res:
            continue
        ref = load(os.path.join(bench, "refs", f"{pid}.json"))
        score = load(os.path.join(bench, "runs", "final-1126", pid, "score.json"))
        missing = [(m["value"], m["feature"]) for m in score["dims"]["missing"] if m["kind"] == "linear"]
        miss_keys = collections.Counter(missing)
        for d in ref.get("dims", []):
            if d["kind"] != "linear":
                continue
            key = (d["value"], d.get("feature"))
            state = "missing" if miss_keys[key] > 0 else "found"
            if state == "missing":
                miss_keys[key] -= 1
            real, npairs = classify(d["value"], res, REF_TOL)
            base = collections.Counter()
            for _ in range(trials):
                f = rnd.choice((rnd.uniform(0.85, 0.97), rnd.uniform(1.03, 1.15)))
                base[classify(d["value"] * f, res, REF_TOL)[0]] += 1
            rows.append({"part": pid, "state": state, "value": d["value"], "feature": d.get("feature"), "class": real, "pairs": npairs, "baseline": base})
    return rows


# --------------------------------------------------------------------- main


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("run")
    ap.add_argument("--json")
    ap.add_argument("--symmetry", action="store_true")
    args = ap.parse_args()
    bench = os.path.dirname(os.path.dirname(os.path.abspath(args.run)))
    results = {}
    for s in sorted(glob.glob(os.path.join(args.run, "*", "summary.json"))):
        part_dir = os.path.dirname(s)
        if not os.path.exists(os.path.join(part_dir, "occt_faces.json")):
            continue
        if not (load(s).get("sheet") or {}).get("ok"):
            continue
        results[os.path.basename(part_dir)] = analyse(part_dir, args.symmetry)

    print("part  complete  faceorder  X(st/comp/miss/cyc)  Y  Z  unresolved  status")
    for pid, r in results.items():
        if "skipped" in r:
            print(f"{pid:<6} SKIPPED: {r['skipped']}")
            continue
        fo = r["face_order"]
        ax = "  ".join(f"{a['stations']}/{a['components']}/{len(a['missing'])}/{len(a['redundant'])}" for a in r["axes"])
        unres = sum(r["unresolved"].values())
        print(f"{pid:<6} {str(r['complete']):<9} {fo['agree']}/{fo['total']:<8} {ax}  unres {unres}  {r['status']}")

    done = [r for r in results.values() if "axes" in r]
    comp_true = [r for r in done if r["complete"]]
    multi = [r for r in comp_true if any(len(a["missing"]) for a in r["axes"])]
    cyc = [r for r in comp_true if any(a["redundant"] for a in r["axes"])]
    print()
    print(f"analysed {len(done)} of {len(results)} drawn parts; skipped {len(results) - len(done)}")
    print(f"sheets certified complete: {len(comp_true)}; with an unlocated station on some axis: {len(multi)}; with a redundant cycle: {len(cyc)}")
    unres = collections.Counter()
    for r in done:
        unres.update(r["unresolved"])
    print("unresolved dimension ends:", dict(unres))
    own = [sum(r["end_on_own_face"][0] for r in done), sum(r["end_on_own_face"][1] for r in done)]
    print(f"dimensions with faces whose ends land on one of their own faces: {own[0]}/{own[1]}")
    status = collections.Counter()
    for r in done:
        status.update(r["status"])
    print("face status:", dict(status))

    rows = validate(results, bench)
    print()
    print("reference linear dimensions (7 parts) as station pairs in our graph:")
    for state in ("missing", "found"):
        sel = [r for r in rows if r["state"] == state]
        real = collections.Counter(r["class"] for r in sel)
        base = collections.Counter()
        for r in sel:
            base.update(r["baseline"])
        nb = sum(base.values()) or 1
        print(f"  {state} ({len(sel)}):")
        for c in ("graph asks for it", "located another way", "no station pair"):
            print(f"    {c:<20} real {real[c]:>3} ({100 * real[c] / max(1, len(sel)):5.1f}%)   chance {100 * base[c] / nb:5.1f}%")
        one = [r for r in sel if r["pairs"] == 1]
        c1 = collections.Counter(r["class"] for r in one)
        print(f"    exactly one station pair at the value: {len(one)}: {dict(c1)}")
    per_part = collections.defaultdict(collections.Counter)
    for r in rows:
        if r["state"] == "missing":
            per_part[r["part"]][r["class"]] += 1
    print("  missing, per part:", {p: dict(c) for p, c in per_part.items()})

    if args.json:
        slim = {}
        for pid, r in results.items():
            s = {k: v for k, v in r.items() if k != "stations"}
            if "axes" in s:
                s["axes"] = [{k: v for k, v in a.items() if k != "comp_of"} for a in s["axes"]]
            slim[pid] = s
        with open(args.json, "w", encoding="utf-8") as fh:
            json.dump({"parts": slim, "validation": rows}, fh, indent=1, default=list)


if __name__ == "__main__":
    main()
