#!/usr/bin/env python3
"""Score a Roshera sheet against the reference dimensions BY FACE, not by value.

usage: python -I score_marks.py runs/final-1126 [runs/drawfix-all ...]
                                [--detail] [--json out.json]

score.py finds a reference dimension by VALUE: any inked dimension of the same
kind class within max(0.05 mm, 0.5 %). A 60 can be credited by the wrong 60,
and a reference 78 by an inked 77.75. refs/marks/<id>.json ties each reference
LINEAR dimension (ref_index into refs/<id>.json "dims") to what it measures:
the faces or axes at its two ends, on one model axis (OCCT's axes, the frame
station_faces.py writes), with a confidence: sure / likely / ambiguous /
unmarkable. An end is one of
  {"plane": [faces]}                         planes square to the axis
  {"axis_of": [faces]}                       the axis of cylinders square to it
  {"tangent_of": face, "side": "min"|"max"}  a cylinder's tangent line
and a mark may carry "also": further drawn instances of the same reference.

FOUND BY FACE: our sheet inks a linear dimension (extent, length, position,
location, pitch) that station_graph.py resolves -- view fitted to model axes,
ends resolved through its faces and value -- to the SAME two stations on the
SAME axis. Each mark end is turned into an offset from the faces' geometry,
then looked up among this run's stations by offset; an end with no station
(a blend our sheet does not locate, a tangent that is no box end) is a named
outcome, not an error.

* A reference of count n with m marked instances (distinct station pairs)
  needs min(n, m) of them joined, as score.py needs n inked dimensions; a
  count beyond the marked instances is reported as a shortfall.
* A pair joined only through a chain of other dimensions is DERIVABLE, not
  found. Hole-table rows and a cylinder's tangent-to-axis tie are reported,
  never counted: neither is a linear dimension between the two stations.
* Only sure and likely marks are scored. Ambiguous marks are listed with the
  candidates our sheet joins; unmarkable marks with their value state and,
  where the mark names a nearby pair ("near"), whether our sheet joins it. A
  mark whose faces do not make the station it claims is refused (MarkError)
  and counted as invalid. Nothing is dropped.

The value column is score.py run unchanged on the FULL reference list, so its
one-to-one assignment is the one the bench reports. Its "assigned" field says
which inked dimension took each reference; that dimension's resolved station
pair says whether the value match was right for the right reason.
"""
import argparse
import collections
import json
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import station_graph as sg  # noqa: E402
from score import score as value_score  # noqa: E402

BENCH = os.path.dirname(os.path.abspath(__file__))
PARTS = ("101", "102", "107", "110", "114", "125", "130")
SETS = {"sure": ("sure",), "sure+likely": ("sure", "likely")}
SQUARE = 1e-6  # a marked plane is square to its axis, a marked axis square to it
AGREE = 1e-3  # the faces named at one mark end make one station (mm)
LOOKUP = 1e-4  # a mark end's offset is one of our stations (mm; sg.BOX_EPS)
DRAWN_TOL = 0.1  # a drawn end on a station (station_graph's own placement bar)
VALUE_TOL = 0.01  # a printed value at a station pair's distance (2-decimal print)
# The kernel's standard projections, drawn (x, y) -> (model axis, sign, offset):
# geometry-engine src/drawing/projection.rs view_matrix_for_projection.
PROJECTION = {
    "FRONT": {0: (0, 1, 0.0), 1: (2, 1, 0.0)},
    "TOP": {0: (0, 1, 0.0), 1: (1, 1, 0.0)},
    "RIGHT": {0: (1, -1, 0.0), 1: (2, 1, 0.0)},
    "BOTTOM": {0: (0, 1, 0.0), 1: (1, -1, 0.0)},
    "LEFT": {0: (1, 1, 0.0), 1: (2, 1, 0.0)},
}
TOL_REL, TOL_ABS = 0.005, 0.05  # score.py's defaults


class MarkError(ValueError):
    """A mark whose faces do not make the station it claims."""


def _principal(v):
    a = sg.unit(v)
    along = [j for j in range(3) if abs(a[j]) >= 1 - SQUARE]
    return along[0] if along else None


def end_offset(end, k, faces):
    """Offset along axis k of one mark end, from the faces' own geometry."""
    offs = []
    if "plane" in end:
        for f in end["plane"]:
            face = faces[f]
            if face["kind"] != "Plane" or _principal(face["normal"]) != k:
                raise MarkError(f"face {f} is not a plane square to {sg.AXES[k]}")
            offs.append(face["point"][k])
    elif "axis_of" in end:
        for f in end["axis_of"]:
            face = faces[f]
            if face["kind"] not in ("Cylinder", "Cone", "Toroid", "Sphere"):
                raise MarkError(f"face {f} ({face['kind']}) has no axis")
            if face["kind"] != "Sphere":
                along = _principal(face["axis"])
                if along is None or along == k:
                    raise MarkError(f"face {f}'s axis is not square to {sg.AXES[k]}")
            offs.append(face["centre"][k])
    elif "tangent_of" in end:
        f = end["tangent_of"]
        face = faces[f]
        along = _principal(face["axis"]) if face["kind"] == "Cylinder" else None
        if along is None or along == k:
            raise MarkError(f"face {f} is not a cylinder square to {sg.AXES[k]}")
        sign = {"min": -1.0, "max": 1.0}[end["side"]]
        offs.append(face["centre"][k] + sign * face["radius"])
    else:
        raise MarkError(f"end {end} names no plane, axis or tangent")
    if max(offs) - min(offs) > AGREE:
        raise MarkError(f"faces of end {end} sit at {sorted(round(o, 4) for o in offs)} on {sg.AXES[k]}")
    return sum(offs) / len(offs)


def _instance(axis, ends, faces):
    if axis not in sg.AXES or not ends or len(ends) != 2:
        raise MarkError(f"instance needs an axis X/Y/Z and two ends (axis {axis})")
    k = sg.AXES.index(axis)
    return k, end_offset(ends[0], k, faces), end_offset(ends[1], k, faces)


def instances(mark, faces, accept=("sure", "likely")):
    """The drawn instances (k, offset a, offset b) of a mark: its own ends and
    each "also" instance whose confidence is accepted."""
    out = [_instance(mark["axis"], mark["ends"], faces)]
    for extra in mark.get("also", []):
        if extra.get("confidence", mark["confidence"]) in accept:
            out.append(_instance(extra["axis"], extra["ends"], faces))
    return out


def same_pair(edge, i, j, k, axis):
    """Does this edge of our graph (on axis `axis`) join stations i and j of
    axis k? The same value elsewhere, or on another axis, is not the pair."""
    return axis == k and {edge[0], edge[1]} == {i, j}


def view_mappings(dims_doc, res, faces, box):
    """Per view, the map from drawn coordinates to model axes used for the
    drawn-ends evidence. A standard view takes the kernel's own projection
    (geometry-engine drawing/projection.rs view_matrix_for_projection: FRONT
    u=+X v=+Z, TOP u=+X v=+Y, RIGHT u=-Y v=+Z, BOTTOM u=+X v=-Y, LEFT u=+Y
    v=+Z; zero translation), valid while the sheet is drawn as modelled
    (summary "frame" AsModelled, true of all 7 reference parts). Any other
    view (DETAIL, SECTION) takes station_graph's fit. The prototype's fit is
    kept beside it for comparison: every view it anchors on an extent fits
    to exactly the kernel projection, but it goes wrong on views with no
    extent (final-1126 110 and 125 RIGHT put the vertical on X; drawfix-all
    110 TOP is shifted 7.75 mm, a hole radius, so a centre-to-centre pitch
    reads tangent to tangent)."""
    st = res["stations"]
    placed = {x["id"] for x in dims_doc.get("placed", [])}
    maps = {}
    for v in dims_doc.get("views", []):
        ds = [x for x in v.get("dimensions", []) if x["id"] in placed]
        lin = [x for x in ds if x["kind"] in sg.LINEAR and sg.direction(x) is not None]
        if not lin:
            continue
        fit = sg.fit_view(ds, st, box)

        def lands(mapping):
            n = 0
            for x in lin:
                d = sg.direction(x)
                if d not in mapping:
                    continue
                k, sigma, t = mapping[d]
                want = set(x["faces"])
                for w in (x["a"][d], x["b"][d]):
                    j = sg.nearest(st[k], sigma * w + t, DRAWN_TOL)
                    if j is not None and (not want or st[k][j]["faces"] & want):
                        n += 1
            return n

        if v["name"] in PROJECTION:
            how, mapping = "kernel projection", PROJECTION[v["name"]]
        elif fit:
            how, mapping = "station_graph fit", fit
        else:
            continue
        agrees = None
        if fit:
            agrees = all(d in mapping and fit[d][:2] == mapping[d][:2] and abs(fit[d][2] - mapping[d][2]) <= 0.01
                         for d in fit)
        maps[v["name"]] = {"how": how, "map": mapping, "lands": lands(mapping), "ends": 2 * len(lin),
                           "fit_lands": lands(fit) if fit else None, "fit_agrees": agrees}
    return maps


def drawn_ends(dims_doc, maps):
    """Each linear dimension's axis, drawn ends in model coordinates and
    printed value: {id: (k, a, b, value)} under its view's mapping."""
    placed = {x["id"] for x in dims_doc.get("placed", [])}
    out = {}
    for v in dims_doc.get("views", []):
        m = maps.get(v["name"])
        if not m:
            continue
        for x in v.get("dimensions", []):
            d = sg.direction(x)
            if x["id"] not in placed or x["kind"] not in sg.LINEAR or d not in m["map"]:
                continue
            try:
                value = float(x["label"])
            except (TypeError, ValueError):
                continue
            k, sigma, t = m["map"][d]
            out[x["id"]] = (k, sigma * x["a"][d] + t, sigma * x["b"][d] + t, value)
    return out


def join(res, k, oa, ob, drawn=None):
    """Whether our sheet states the pair (oa, ob) on axis k: by a dimension
    the graph resolved to those two stations, or else by one drawn from the
    one to the other at their distance (`drawn`, see drawn_ends)."""
    st = res["stations"][k]
    i, j = sg.nearest(st, oa, LOOKUP), sg.nearest(st, ob, LOOKUP)
    out = {"axis": sg.AXES[k], "offsets": [round(oa, 4), round(ob, 4)], "stations": [i, j],
           "joined_by": [], "drawn_by": [], "hole_table_by": [], "derivable": False}
    lo, hi = sorted((oa, ob))
    for did, (kk, ma, mb, value) in sorted((drawn or {}).items()):
        a, b = sorted((ma, mb))
        if kk == k and abs(value - (hi - lo)) <= VALUE_TOL and abs(a - lo) <= DRAWN_TOL and abs(b - hi) <= DRAWN_TOL:
            out["drawn_by"].append(did)
    drawn_note = "; drawn on the pair at its value by " + ",".join(out["drawn_by"]) if out["drawn_by"] else ""
    if i is None or j is None:
        gone = [round(o, 4) for o, s in ((oa, i), (ob, j)) if s is None]
        out["why"] = f"no station of our graph at {sg.AXES[k]}={gone}" + drawn_note
        return out
    if i == j:
        out["why"] = "both ends are one station"
        return out
    for kk in range(3):
        for edge in res["edges"][kk]:
            if not same_pair(edge, i, j, k, kk):
                continue
            if edge[3] in sg.LINEAR:
                out["joined_by"].append(edge[2])
            elif edge[3] == "hole_table":
                out["hole_table_by"].append(edge[2])
    comp = res["axes"][k]["comp_of"]
    out["derivable"] = comp[i] == comp[j]
    if out["joined_by"]:
        out["why"] = "joined"
    elif out["drawn_by"]:
        out["why"] = "drawn on the pair at its value (the graph resolved it elsewhere)"
    elif out["derivable"]:
        out["why"] = "derivable through other dimensions, not stated"
    else:
        out["why"] = "stations exist; nothing joins them"
    return out


def stated(j):
    """An instance our sheet states: by the graph, or by its drawn ends."""
    return bool(j["joined_by"] or j["drawn_by"])


def hole_rows_stating(rows, faces, box, k, oa, ob):
    """Tags of the hole-table rows that print the pair (oa, ob) on axis k:
    one end is a box end, the other the axis of a cylinder of the row's
    diameter, and the row's x or y is their distance. Read from the rows, not
    from station_graph's hole edges, which join a row to the first station
    holding the hole's face -- its tangent line, not its axis
    (station_graph.hole_edges_as_pairs)."""
    tags = []
    for row in rows:
        r = (row.get("diameter_mm") or 0) / 2
        nums = [v for v in (sg.number(row.get("x")), sg.number(row.get("y"))) if v is not None]
        for end, other in ((oa, ob), (ob, oa)):
            if not any(abs(end - box[c][k]) <= sg.BOX_EPS for c in (0, 1)):
                continue
            if not any(abs(abs(other - end) - v) <= 6e-3 for v in nums):
                continue
            if any(f["kind"] == "Cylinder" and abs(f["radius"] - r) <= 2e-3 and abs(f["centre"][k] - other) <= 1e-3
                   and _principal(f["axis"]) not in (None, k) for f in faces):
                tags.append(row.get("tag"))
    return sorted(set(tags))


def _inked_ids(summary, dims_doc):
    """dims.json id of each entry of summary.json's inked list (same order)."""
    placed = {x["id"] for x in dims_doc.get("placed", [])}
    ordered = [x for v in dims_doc.get("views", []) for x in v.get("dimensions", []) if x["id"] in placed]
    inked = (summary.get("sheet") or {}).get("inked", [])
    if len(ordered) != len(inked) or any(
        (a["kind"], a.get("label")) != (b["kind"], b.get("label")) for a, b in zip(inked, ordered)
    ):
        raise ValueError("summary.json inked list and dims.json placed dimensions differ")
    return [x["id"] for x in ordered], inked


def score_part(res, faces, ref, marks_doc, summary, dims_doc, drawn=None, box=None):
    """Score one part's marks. `res` is station_graph.analyse's result,
    `drawn` the drawn-ends evidence (drawn_ends); without it only the graph's
    resolution counts. With the part's `box`, each instance also lists the
    hole-table rows that print its pair (`table_by`: reported, not counted)."""
    dims = ref.get("dims", [])
    rows = (summary.get("sheet") or {}).get("hole_table", [])
    vres = value_score(summary, {**ref, "dims": [{**d, "_i": n} for n, d in enumerate(dims)]}, TOL_REL, TOL_ABS)
    state = {n: "found" for n in range(len(dims))}
    for m in vres["dims"]["missing"]:
        state[m["_i"]] = "missing"
    for m in vres["dims"]["wrong_kind"]:
        state[m["_i"]] = "wrong_kind"
    ids, inked = _inked_ids(summary, dims_doc)
    per_dim = res.get("per_dim", {})

    def taker(n):
        did = ids[n]
        got = per_dim.get(did)
        rec = {"id": did, "kind": inked[n]["kind"], "label": inked[n].get("label")}
        if got is None:
            rec["resolved"] = "not a linear dimension the graph reads"
        else:
            view, k, pair, how = got
            rec["view"] = view
            if pair is None:
                rec["resolved"] = how
            else:
                st = res["stations"][k]
                rec["resolved"] = how
                rec["axis"] = sg.AXES[k]
                rec["offsets"] = [round(st[pair[0]]["offset"], 4), round(st[pair[1]]["offset"], 4)]
                rec["pair"] = [k, sorted(pair)]
        return rec

    out = {"marks": [], "ambiguous": [], "unmarkable": [], "invalid": [],
           "counts": dict(collections.Counter(m["confidence"] for m in marks_doc["marks"])),
           "reference": len(dims), "value_found_all": vres["dims"]["found"]}
    face_of = {}  # ref index -> found by face (sure/likely marks only)
    for m in marks_doc["marks"]:
        n = m["ref_index"]
        r = dims[n]
        if r["kind"] != "linear" or abs(r["value"] - m["value"]) > 1e-9:
            out["invalid"].append({"ref_index": n, "why": f"mark value {m['value']} is not reference {r}"})
            continue
        base = {"ref_index": n, "ref_value": r["value"], "confidence": m["confidence"], "value": state[n],
                "assigned": [taker(t) for t in vres["dims"]["assigned"][n]], "why_mark": m.get("why")}
        conf = m["confidence"]
        if conf == "ambiguous":
            axes = m.get("candidate_axes") or [m["axis"]] * len(m.get("candidates", []))
            joined = []
            for axis, ends in zip(axes, m.get("candidates", [])):
                try:
                    k, oa, ob = _instance(axis, ends, faces)
                    joined.append(stated(join(res, k, oa, ob, drawn)))
                except MarkError as err:
                    joined.append(f"invalid: {err}")
            out["ambiguous"].append({**base, "value_state": state[n], "candidate_joined": joined})
            continue
        if conf == "unmarkable":
            rec = {**base, "value_state": state[n]}
            if m.get("near"):
                try:
                    k, oa, ob = _instance(m["near"]["axis"], m["near"]["ends"], faces)
                    j = join(res, k, oa, ob, drawn)
                    rec["near"] = {"delta": m["near"].get("delta"), "joined": stated(j),
                                   "joined_by": j["joined_by"] + j["drawn_by"]}
                except MarkError as err:
                    rec["near"] = {"invalid": str(err)}
            out["unmarkable"].append(rec)
            continue
        try:
            insts = instances(m, faces, SETS["sure+likely"])
        except MarkError as err:
            out["invalid"].append({**base, "why": str(err)})
            continue
        joins, seen = [], set()
        for k, oa, ob in insts:
            key = (k, tuple(sorted((round(oa, 4), round(ob, 4)))))
            if key in seen:
                continue
            seen.add(key)
            j = join(res, k, oa, ob, drawn)
            j["table_by"] = hole_rows_stating(rows, faces, box, k, oa, ob) if box else []
            joins.append(j)
        count = int(r.get("count", 1))
        need = min(count, len(joins))
        got = sum(1 for j in joins if stated(j))
        found = got >= need
        found_graph = sum(1 for j in joins if j["joined_by"]) >= need
        face_of[n] = found
        if found and state[n] == "found":
            cross = "both found"
        elif found:
            cross = "face found, value missed"
        elif state[n] == "found":
            takers = base["assigned"]
            if any("pair" not in t for t in takers):
                cross = "value found, by a dimension the graph does not resolve"
            else:
                cross = "value found, by a dimension between other stations"
        else:
            cross = "both missing"
        with_table = sum(1 for j in joins if stated(j) or j["table_by"]) >= need
        out["marks"].append({**base, "instances": joins, "need": need, "joined": got,
                             "count_shortfall": max(0, count - len(joins)), "face_found": found,
                             "face_found_graph": found_graph, "face_or_table": with_table, "cross": cross})

    sets = {}
    for name, accept in SETS.items():
        sel = [x for x in out["marks"] if x["confidence"] in accept]
        sets[name] = {
            "n": len(sel),
            "face_found": sum(1 for x in sel if x["face_found"]),
            "face_found_graph": sum(1 for x in sel if x["face_found_graph"]),
            "face_or_table": sum(1 for x in sel if x["face_or_table"]),
            "value_found": sum(1 for x in sel if x["value"] == "found"),
            "derivable_only": sum(1 for x in sel if not x["face_found"]
                                  and all(j["derivable"] or stated(j) for j in x["instances"])),
            "cross": dict(collections.Counter(x["cross"] for x in sel)),
        }
    out["sets"] = sets
    # every reference: by face where a sure/likely mark scores it, else by value
    out["hybrid_found"] = sum(1 for n in range(len(dims)) if face_of.get(n, state[n] == "found") is True)
    out["face_of"] = face_of
    out["value_state"] = state
    return out


def load(path):
    with open(path, encoding="utf-8") as fh:
        return json.load(fh)


def score_run(run, parts=PARTS):
    results = {}
    for pid in parts:
        part_dir = os.path.join(run, pid)
        if not os.path.exists(os.path.join(part_dir, "occt_faces.json")):
            results[pid] = {"skipped": "no occt_faces.json (run station_faces.py under freecadcmd)"}
            continue
        res = sg.analyse(part_dir)
        if "skipped" in res:
            results[pid] = {"skipped": res["skipped"]}
            continue
        occt = load(os.path.join(part_dir, "occt_faces.json"))
        dims_doc = load(os.path.join(part_dir, "dims.json"))
        maps = view_mappings(dims_doc, res, occt["faces"], occt["box"])
        results[pid] = score_part(
            res, occt["faces"], load(os.path.join(BENCH, "refs", f"{pid}.json")),
            load(os.path.join(BENCH, "refs", "marks", f"{pid}.json")),
            load(os.path.join(part_dir, "summary.json")), dims_doc, drawn_ends(dims_doc, maps), occt["box"],
        )
        results[pid]["view_maps"] = {name: {k: v for k, v in m.items() if k != "map"} for name, m in maps.items()}
    return results


def frac(a, b):
    return f"{a}/{b}" + (f" ({100 * a / b:.0f}%)" if b else "")


def report(label, results, detail=False):
    print(f"== {label}")
    print("part  marks         | SURE           | SURE+LIKELY    | ambig.  | unmarkable | all refs")
    print("      s/l/a/u/bad   | face graph val | face graph val | joined  | value-fnd  | value hybrid")
    tot = collections.Counter()
    cross = collections.Counter()
    for pid, r in results.items():
        if "skipped" in r:
            print(f"{pid:<5} SKIPPED: {r['skipped']}")
            continue
        c = r["counts"]
        s, sl = r["sets"]["sure"], r["sets"]["sure+likely"]
        amb = sum(1 for a in r["ambiguous"] if any(x is True for x in a["candidate_joined"]))
        unm = sum(1 for u in r["unmarkable"] if u["value_state"] == "found")
        marks = f"{c.get('sure', 0)}/{c.get('likely', 0)}/{c.get('ambiguous', 0)}/{c.get('unmarkable', 0)}/{len(r['invalid'])}"
        print(f"{pid:<5} {marks:<13} | {s['face_found']:>3} {s['face_found_graph']:>4} {s['value_found']:>3} /{s['n']:<2}"
              f"| {sl['face_found']:>3} {sl['face_found_graph']:>4} {sl['value_found']:>3} /{sl['n']:<2}"
              f"| {amb}/{len(r['ambiguous'])}     | {unm:>2}/{len(r['unmarkable']):<2}      "
              f"| {r['value_found_all']:>3} {r['hybrid_found']:>3} /{r['reference']}")
        tot.update({"sure_n": s["n"], "sure_face": s["face_found"], "sure_graph": s["face_found_graph"],
                    "sure_value": s["value_found"], "sl_n": sl["n"], "sl_face": sl["face_found"],
                    "sl_graph": sl["face_found_graph"], "sl_value": sl["value_found"],
                    "amb_n": len(r["ambiguous"]), "amb_joined": amb, "unm_n": len(r["unmarkable"]),
                    "unm_value": unm, "invalid": len(r["invalid"]), "refs": r["reference"],
                    "value_all": r["value_found_all"], "hybrid": r["hybrid_found"],
                    "sl_derivable": sl["derivable_only"], "sure_table": s["face_or_table"],
                    "sl_table": sl["face_or_table"]})
        cross.update(sl["cross"])
    print(f"TOTAL sure: face {frac(tot['sure_face'], tot['sure_n'])} (graph alone {tot['sure_graph']}), "
          f"value {frac(tot['sure_value'], tot['sure_n'])}")
    print(f"      sure+likely: face {frac(tot['sl_face'], tot['sl_n'])} (graph alone {tot['sl_graph']}), "
          f"value {frac(tot['sl_value'], tot['sl_n'])}")
    print(f"      ambiguous {tot['amb_n']} (a candidate joined: {tot['amb_joined']}); unmarkable {tot['unm_n']} "
          f"(value-found {tot['unm_value']}); invalid marks {tot['invalid']}")
    print(f"      all {tot['refs']} references: value {frac(tot['value_all'], tot['refs'])}; "
          f"hybrid (face where marked sure/likely, else value) {frac(tot['hybrid'], tot['refs'])}")
    print(f"      counting hole-table rows that print the pair too: sure {tot['sure_table']}/{tot['sure_n']}, "
          f"sure+likely {tot['sl_table']}/{tot['sl_n']}")
    print(f"      sure+likely not found but derivable through other dimensions: {tot['sl_derivable']}")
    print("      sure+likely, face vs value:", dict(cross))
    if detail:
        for pid, r in results.items():
            for x in r.get("marks", []):
                if x["cross"] in ("both found", "both missing") and x["face_found"] == x["face_found_graph"]:
                    continue
                print(f"  {pid}#{x['ref_index']} {x['ref_value']} [{x['confidence']}] {x['cross']}")
                for j in x["instances"]:
                    print(f"      want {j['axis']} {j['offsets']}: {j['why']} {j['joined_by'] or ''}")
                for t in x["assigned"]:
                    print(f"      value taker {t}")
            for x in r.get("invalid", []):
                print(f"  {pid}#{x['ref_index']} INVALID {x['why']}")
            for name, m in r.get("view_maps", {}).items():
                if not m["fit_agrees"]:
                    print(f"  {pid} {name}: {m['how']} lands {m['lands']}/{m['ends']} own-face ends; "
                          f"station_graph fit differs, lands {m['fit_lands']}")
    return tot


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("runs", nargs="+")
    ap.add_argument("--detail", action="store_true")
    ap.add_argument("--json")
    args = ap.parse_args()
    out = {}
    for run in args.runs:
        results = score_run(run)
        report(os.path.basename(os.path.normpath(run)), results, args.detail)
        out[os.path.basename(os.path.normpath(run))] = results
    if args.json:
        with open(args.json, "w", encoding="utf-8") as fh:
            json.dump(out, fh, indent=1, default=list)


if __name__ == "__main__":
    main()
