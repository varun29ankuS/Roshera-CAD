#!/usr/bin/env python3
"""Score one drawing sheet the way a shop checker would (gates G1-G4, scores S1-S11 of PLAN.md section 1.3).

    python score.py <part.step> <sheet.txt | sheet.svg> [--human human/<id>.txt] [--seconds 12.3]
                    [--out result.json] [--final]

Truth is an independent reading of the STEP by OCCT (truth.py). The sheet is read as a person reads it: printed
text and where it is drawn (sheet.py, svg.py). No certificate, face list or hole table from our own kernel is used.

Each row is {status, score, findings}: status pass | fail | not measured | not applicable. "not measured" is never
a pass. Each defect has ONE owning row; S1 is derived from G3 and G4 and says so. The headline is the worst row.
"""
import json
import math
import os
import sys

import guard
import truth
from bind import Binder, make_views, orient, wrong_side, _vec
from model import Model, OTHER, AX, dependent
from sheet import parse_text

GATES = ("G1", "G2", "G3", "G4")
SCORES = ("S1", "S2", "S3", "S4", "S5", "S6", "S7", "S8", "S9", "S10", "S11")
REACH = {"px": 9.0, "mm": 0.6}


def row(status, score=None, findings=(), **k):
    return dict(status=status, score=score, findings=list(findings), **k)


def analyse(t, sheet):
    """Bind the sheet to the part and work out what is fixed. Shared by every row."""
    m = Model(t)
    reach = REACH[sheet["unit"]]
    o = orient(sheet, m, reach)
    if o is None:
        return dict(model=m, views={}, bound=[dict(status="unresolved", why="the outlines do not fit the part")
                                              for _ in sheet["dims"]], oriented=False, reach=reach)
    rot, flips, _ = o
    views = make_views(sheet, rot, t["bbox"], flips)
    axes = centre_axes(sheet, m, views, reach)
    b = Binder(m, sheet, views, reach)
    bound = [b.bind(d) for d in sheet["dims"]]
    # A mismatch on a hand-read sheet is looked at again by eye. Where the fault is this reader's, not the
    # sheet's, it is not measured (human/REVIEW.txt names each one and why). Never applied to our own sheets.
    for d, r in zip(sheet["dims"], bound):
        why = sheet.get("review", {}).get((d["view"], d["text"]))
        if why and r["status"] == "contradicted":
            r.update(status="unresolved", why="reviewed: " + why)
    return dict(model=m, views=views, bound=bound, binder=b, oriented=True, rot=rot, reach=reach, axes=axes, flips=flips)


def explicit_rows(sheet, an):
    """[(dim index, row)] for every printed dimension that touches the part. A wrong number still says WHICH size
    or place it means, so it counts here and is reported by G2 alone."""
    out = []
    for d, r in zip(sheet["dims"], an["bound"]):
        if r["status"] == "unresolved":
            continue
        for q in ([r["row"]] if "rows" not in r or d["kind"] == "dia" else []) + r.get("rows", []):
            if q:
                out.append((d["i"], q))
    return out


def centre_axes(sheet, m, views, reach):
    """[(axis, position, unknown)] for every drawn centreline: the middle of the part, or of a pair of its features,
    within reach of the line. Dimensions may start on it, and like features pair up about it."""
    out = []
    for c in sheet["centrelines"]:
        v = views.get(c["view"])
        if v is None:
            continue
        d = "h" if c["dir"] == "v" else "v"         # a vertical line is a horizontal position
        ax, at, tol = v.ax[d][0], v.at(d, c["at"]), max(reach * v.scale[d], 0.02)
        lo, hi = m.t["bbox"]
        st = [(k, x) for k, x in m.x.items() if k[0] == "S" and k[1] == ax]
        if c.get("pair"):
            ends = [min(((abs(x - v.at(d, q)), k, x) for k, x in st), key=lambda e: e[0]) for q in c["pair"]]
            c0 = (ends[0][2] + ends[1][2]) / 2
            if max(e[0] for e in ends) <= tol and abs(c0 - at) <= tol:
                ck = next((k for k, x in st if abs(x - c0) < 1e-3), None) or ("S", ax, "centreline %.3f" % c0)
                m.x.setdefault(ck, c0)
                m.rows.append(("pair", {ends[0][1]: 1.0, ends[1][1]: 1.0, ck: -2.0}))
            continue
        near = [q for q in [(lo[ax] + hi[ax]) / 2] + [x for _, x in st] if abs(q - at) <= tol]
        if not near:
            continue
        # the middle of the part wins over a feature that happens to lie close to it
        c0 = min(near, key=lambda q: (abs(q - (lo[ax] + hi[ax]) / 2) > 1e-3, abs(q - at)))
        if any(a == ax and abs(p - c0) < 1e-3 for a, p, _ in out):
            continue
        ck = next((k for k, x in st if abs(x - c0) < 1e-3), None) or ("S", ax, "centreline %.3f" % c0)
        m.x.setdefault(ck, c0)
        out.append((ax, c0, ck))
    return out


def convention_rows(sheet, an):
    m, views = an["model"], an["views"]
    rows = [r for _, r in m.rows if r]
    for ax, c0, ck in an.get("axes", []):
        st = [(k, x) for k, x in m.x.items() if k[0] == "S" and k[1] == ax]
        for i, (k, x) in enumerate(st):
            for q, y in st[i + 1:]:
                if abs((x + y) / 2 - c0) < 1e-3 and k != ck and q != ck:
                    rows.append({k: 1.0, q: 1.0, ck: -2.0})
        inc = [p for p in m.t["inclined"] if ax in OTHER[p["w"]]]
        for i, p in enumerate(inc):
            j = OTHER[p["w"]].index(ax)
            for q in inc[i + 1:]:
                if q["w"] != p["w"]:
                    continue
                mir = [-p["n"][0], p["n"][1]] if j == 0 else [p["n"][0], -p["n"][1]]
                if math.dist(mir, q["n"]) < 1e-5 and abs(q["d"] - (p["d"] - 2 * c0 * p["n"][j])) < 1e-2:
                    a, b, u, w = p["vars"][0], q["vars"][0], p["vars"][1], q["vars"][1]
                    rows.append({a: 1.0, b: 1.0})
                    cs = math.cos if j == 0 else math.sin
                    rows.append(m.grad(lambda x, a=a, u=u, w=w, ck=ck, cs=cs: x[w] - x[u] + 2 * x[ck] * cs(x[a])))
    for kind, val in sheet["defaults"]:
        if kind == "R":
            rows += [{k: 1.0} for k, x in m.x.items() if k[0] == "R" and k[1] == "arc" and abs(x - val) < 2e-3]
        elif kind == "C" and an.get("binder"):
            for legs, rs, _, _ in an["binder"]._legs():
                if all(abs(l - val) < 2e-3 for l in legs):
                    rows += rs
    # a leader "C3" is 45 degrees; `ang=` states another angle: both legs are then given, handled in the binder
    for e in sheet["equal"]:
        v = views.get(e["view"])
        if v is None:
            continue
        ax = v.ax[e["dir"]][0]
        st = sorted((x, k) for k, x in m.x.items() if k[0] == "S" and k[1] == ax and isinstance(k[2], float))
        for x0, k0 in st:
            ch = [k0]
            for n in range(1, e["n"] + 1):
                q = next((k for x, k in st if abs(x - x0 - n * e["pitch"]) < 0.02), None)
                if q is None:
                    break
                ch.append(q)
            if len(ch) == e["n"] + 1:
                rows += [{a: -1.0, b: 1.0} for a, b in zip(ch, ch[1:])]
    return [r for r in rows if r]


def said_twice(sheet, an):
    """Dimensions that say what earlier ones already said: a repeat, or the last link of a closed chain."""
    rows, sizes, out, n, table = [], {}, [], 0, []
    for d, r in sorted(zip(sheet["dims"], an["bound"]), key=lambda q: (q[0].get("ref", False), q[0]["i"])):
        if r["status"] == "unresolved" or d.get("ref"):
            continue
        n += 1
        if not r.get("row"):
            continue
        if d["kind"] in ("linear", "aligned") and not d.get("round"):
            if d.get("table") and any(dependent([q], r["row"]) for q in table):
                continue                    # a table prints X and Y for every hole: like positions are not a repeat
            if d.get("table"):
                table.append(r["row"])
            if dependent(rows, r["row"]):
                out.append("%s in %s: already given by the other dimensions (%s)" % (d["text"], d["view"],
                                                                                    r.get("what", "")))
            else:
                rows.append(r["row"])
        elif d["kind"] in ("dia", "rad") or d.get("round"):
            if r.get("loose"):
                continue
            key = (r["feat"], r["var"])
            group = [c for c in an["model"].t["cyls"] if c["vars"][2] == r["var"]]
            whole = d.get("n", 1) >= len(group) > 1
            if key in sizes or (r["var"], "all") in sizes:
                out.append("%s in %s: this size is already given" % (d["text"], d["view"]))
            sizes[key] = 1
            if whole:
                sizes[(r["var"], "all")] = 1
    return out, n


def names(feats, k=12):
    return [f["name"] for f in feats[:k]] + (["and %d more" % (len(feats) - k)] if len(feats) > k else [])


def score(t, sheet, human=None, seconds=None, files=None):
    an = analyse(t, sheet)
    m, dims, bound = an["model"], sheet["dims"], an["bound"]
    R = {}
    exp = explicit_rows(sheet, an)
    conv = convention_rows(sheet, an)
    is_fixed, start = m.fixed(conv + [r for _, r in exp])

    # ── G1 ───────────────────────────────────────────────────────────────
    if files is None:
        R["G1"] = row("not applicable", findings=["a drawing made by a person: no build time"])
    else:
        bad = [k for k, ok in files.items() if not ok]
        late = seconds is not None and seconds > 30
        R["G1"] = row("fail" if bad or late else "not measured" if seconds is None else "pass",
                      0 if bad or late else None if seconds is None else 100,
                      ["no %s" % k for k in bad] + (["took %.0f s, limit 30" % seconds] if late else []))

    # ── G2 no wrong value ────────────────────────────────────────────────
    wrong, open_, rounded = [], [], []
    n_values = 0
    for d, r in zip(dims, bound):
        n_values += 1
        if r["status"] == "contradicted":
            wrong.append("%s in %s: the STEP has %.4g (%s)" % (d["text"], d["view"], r["true"], r.get("what", "")))
        elif r["status"] == "unresolved":
            open_.append("%s in %s: %s" % (d["text"], d["view"], r["why"]))
        elif r["status"] == "rounded":
            rounded.append("%s in %s: the STEP has %.4f" % (d["text"], d["view"], r["true"]))
        for c in r.get("claims", []):
            n_values += 1
            if c["status"] == "contradicted":
                wrong.append("%s in %s: %s %s, the STEP has %s" % (d["text"], d["view"], c["name"], c["printed"],
                             c["true"] if not isinstance(c["true"], float) else round(c["true"], 3)))
        if d.get("n") and d["kind"] == "dia" and r.get("hole"):
            same = same_holes(m, r, d)
            most = sum(walls(m, f["hole"], r["true"] / 2) for f in same)
            if d["n"] > most + r.get("extra", 0):
                wrong.append("%dx %s in %s: the part has %d" % (d["n"], d["text"], d["view"], most))
    # chamfers of one size, or faces of one angle, may be counted view by view: together no more than the part has
    counted = {}
    for d, r in zip(dims, bound):
        if d.get("n") and r.get("alike"):
            counted.setdefault((d["kind"], round(r["true"], 3)), [d, r["alike"], 0])[2] += d["n"]
    for d, has, said in counted.values():
        if said > has:
            wrong.append("%s counted %d times: the part has %d" % (d["text"], said, has))
    side = wrong_side(sheet, m, an["views"], an["flips"]) if an["oriented"] else []
    n_values += len(side)
    wrong += side
    open_ += ["unreadable: " + u for u in sheet["unreadable"]]
    good = n_values - len(wrong) - len(open_)
    R["G2"] = row("fail" if wrong else "not measured" if open_ or not dims else "pass",
                  round(100 * good / n_values) if n_values else None, wrong, unresolved=open_, rounded=rounded,
                  values=n_values, not_in_step=[
                      "%s thread" % d.get("th", d.get("thread")) for d in dims if d.get("th") or d.get("thread")])

    # ── G3 every hole shown and called out ───────────────────────────────
    stated = {}
    for d, r in zip(dims, bound):
        if r["status"] == "unresolved" or "var" not in r:
            continue
        stated.setdefault(r["var"], []).append((d, r))
    short = {}
    miss, unsure = [], []
    # a callout that is printed but could not be tied to its hole may be the one a hole lacks: not a failure
    loose = [d["value"] for d, r in zip(dims, bound) if r["status"] == "unresolved" and (d["kind"] == "dia" or d.get("round"))]
    holes = [f for f in m.features if f["kind"] == "hole"]
    fixed_sizes = {k for _, q in exp for k in q if k[0] in "RA"}
    for f in holes:
        lack = [k for k in f["sizes"] if k[0] == "R" and k not in fixed_sizes]
        if lack and all(any(abs(2 * m.x[k] - q) < .05 for q in loose) for k in lack):
            unsure.append("%s: its callout is printed but could not be tied to it" % f["name"])
            continue
        if lack:
            miss.append("%s: no callout for %s" % (f["name"], ", ".join("O%.4g" % (2 * m.x[k]) for k in lack)))
            short[f["name"]] = 1
    # "3x" on a set of four leaves one hole out
    seen_sets = set()
    for var, uses in stated.items():
        # a plain "4 x O15" does not speak for the O15 counterbores of other holes
        hs = [f for f in holes if var == min((k for k in f["sizes"] if k[1] == "bore"), key=lambda k: m.x[k])]
        if not hs or not all(d.get("n") for d, _ in uses):
            continue
        n = sum(d["n"] for d, _ in uses)
        if n < len(hs) and var not in seen_sets:
            seen_sets.add(var)
            miss.append("O%.4g is called out %d times, the part has %d" % (2 * m.x[var], n, len(hs)))
            for f in hs[n:]:
                short[f["name"]] = 1
    R["G3"] = row("not applicable" if not holes else "fail" if miss else
                  "not measured" if unsure else "pass",
                  round(100 * (len(holes) - len(short)) / len(holes)) if holes else None, miss, holes=len(holes),
                  unresolved=unsure)

    # ── G4 made from the sheet alone ─────────────────────────────────────
    own, derived, seen = [], [], set()
    for f in m.features:
        free = [k for k in f["vars"] if not is_fixed(k)]
        if free == [f.get("loose")]:        # held only by the rolled edges at its ends, which are not modelled
            m.unmeasured.append({"id": f.get("cone"), "type": "taper between rolled edges", "area": 0})
            continue
        if not free:
            continue
        if f["name"] in short:
            free2 = [k for k in free if k[0] == "S"]
            derived.append(f["name"])
            free = [k for k in free2 if k in f.get("loc", [])]
            if not free:
                continue
        own.append((f, free))
    lines = []
    for f, free in own:
        if all(k in seen for k in free):
            pass
        seen.update(free)
        lines.append("%s: free %s" % (f["name"], ", ".join(sorted({_free_name(m, k) for k in free}))))
    centred = centred_only(t, m, conv, exp, is_fixed)
    unread = [u for u in m.unmeasured]
    total = len(m.features)
    st = "fail" if own else "not measured" if unread or open_ or not an["oriented"] else "pass"
    R["G4"] = row(st, round(100 * (total - len(own)) / total) if total else None, lines[:40], features=total,
                  free=len(own), unread_faces=len(unread), would_pass_if_centred=centred, model3d=sheet["model3d"])

    # ── S1, derived ──────────────────────────────────────────────────────
    lost = {f["name"] for f, _ in own} | set(short)
    R["S1"] = row("not measured" if not total or not an["oriented"] else "pass" if not lost else "fail",
                  round(100 * (total - len(lost)) / total) if total else None,
                  ["%d of %d features not fully sized and located (see G3, G4)" % (len(lost), total)] if lost else [],
                  derived=True)

    # ── S2 ───────────────────────────────────────────────────────────────
    twice, n = said_twice(sheet, an)
    R["S2"] = row("not measured" if not n else "fail" if twice else "pass",
                  round(100 * (n - len(twice)) / n) if n else None, twice)
    R["S3"] = views_row(m, sheet, an)
    R["S4"] = sections_row(m, sheet, an)

    # ── S5, S6 ───────────────────────────────────────────────────────────
    ov = sheet["overlaps"]
    nt = max(1, len(dims if sheet["unit"] == "px" else sheet["texts"] or dims))
    R["S5"] = row("not measured") if ov is None else row(
        "fail" if ov else "pass", max(0, round(100 * (1 - len(ov) / nt))), ov[:30], count=len(ov),
        how="by eye" if sheet["unit"] == "px" else "text boxes against text, lines and outlines")
    if not sheet["texts"] or not sheet["paper"]:
        R["S6"] = row("not measured", findings=["no text heights" if sheet["paper"] else "the sheet size is not printed"])
    else:
        need = 2.5 if sheet["paper"] == "A4" else 3.5
        read = [x for x in sheet["texts"] if not x["cls"].startswith("logo")]
        low = [x for x in read if x["cap"] < need - (0.2 if sheet["unit"] == "px" else 0.05)]     # a pixel is 0.2-0.3 mm
        kinds = sorted({(x["cls"], round(x["cap"], 2)) for x in low})
        R["S6"] = row("fail" if low else "pass", round(100 * (1 - len(low) / len(read))),
                      ["%s text %.2f mm, %s needs %.1f" % (c, h, sheet["paper"], need) for c, h in kinds],
                      not_checked="line gaps" if sheet["unit"] == "px" else None)
    R["S7"] = callouts_row(m, sheet, an)

    # ── S8, S9 ───────────────────────────────────────────────────────────
    # DraftCAD's STEP files carry no tolerances or datums, so there is nothing a maker of drawings could copy.
    bad = [f for f in sheet["fcf"] if not _fcf_ok(f, sheet["datums"])]
    R["S8"] = row("fail" if bad else "not applicable", 0 if bad else None,
                  ["frame not valid: " + b for b in bad] or ["the STEP gives no tolerances or datums"])
    if sheet["unit"] == "px":
        R["S9"] = row("not applicable", findings=["a person may add tolerances from what they know"])
    else:
        inv = list(sheet["invented"] or [])
        inv += ["tolerance %s on %s in %s" % (d["tol"], d["text"], d["view"]) for d in dims
                if d.get("tol") and not d.get("tc")]
        k = max(1, len(dims))
        # a general tolerance rides on every size that prints none of its own
        share = 1.0 if sheet["invented"] else len(inv) / k
        R["S9"] = row("fail" if inv else "pass", max(0, round(100 * (1 - share))), inv)
    ch = sheet["checks"]
    if ch is None:
        R["S10"] = row("not measured", findings=["line widths and frame cannot be read from this image"])
    else:
        bad = [k for k, ok in ch.items() if not ok]
        R["S10"] = row("fail" if bad else "pass", round(100 * (len(ch) - len(bad)) / len(ch)), bad,
                       checked=sorted(ch))
    R["S11"] = agree(t, sheet, an, conv, exp, human) if human else row(
        "not applicable" if sheet["unit"] == "px" else "not measured", findings=["no human sheet given"])

    ran = {k: v["score"] for k, v in R.items() if v["score"] is not None and v["status"] in ("pass", "fail")}
    worst = min(ran, key=lambda k: (ran[k], k)) if ran else None
    return dict(id=sheet["id"], rows={k: R[k] for k in GATES + SCORES}, oriented=an["oriented"],
                gates_failed=[g for g in GATES if R[g]["status"] == "fail"],
                gates_not_measured=[g for g in GATES if R[g]["status"] == "not measured"],
                worst=[worst, ran.get(worst)], dims=len(dims),
                bound=[dict(text=d["text"], view=d["view"], kind=d["kind"], status=r["status"],
                            true=r.get("true"), what=r.get("what", r.get("why"))) for d, r in zip(dims, bound)])


def walls(m, hole, radius):
    """Walls a hole of this size goes through: a drill through both walls of a channel is written O4.2 or 2x O4.2."""
    h = next(q for q in m.t["holes"] if q["id"] == hole)
    spans = sorted(s["z"] for s in h["steps"] if abs(s.get("r", 0) - radius) < 0.05)
    return max(1, sum(i == 0 or z[0] > spans[i - 1][1] + 1e-6 for i, z in enumerate(spans)))


def same_holes(m, r, d):
    """Holes this callout can speak for: same size, same direction."""
    h = next(f for f in m.features if f.get("hole") == r["hole"])
    return [f for f in m.features if f["kind"] == "hole" and f["w"] == h["w"] and r["var"] in f["sizes"]]


def _free_name(m, k):
    if k[0] == "S":
        return "position %s=%.3f" % (AX[k[1]], m.x[k])
    if k[0] == "R":
        return "size %s%.4g" % ("O" if k[1] != "arc" else "R", m.x[k] * (2 if k[1] != "arc" else 1))
    return {"T": "slant angle", "A": "cone angle", "D": "slant position", "Z": "cone length", "K": "cone place"}[k[0]]


def centred_only(t, m, conv, exp, is_fixed):
    """How many unfixed features a reader would fix by assuming the part is symmetric although no centreline says so."""
    lo, hi = t["bbox"]
    extra = []
    for ax in range(3):
        st = [(k, x) for k, x in m.x.items() if k[0] == "S" and k[1] == ax]
        for i, (k, x) in enumerate(st):
            for q, y in st[i + 1:]:
                if abs((x + y) - (lo[ax] + hi[ax])) < 2e-3:
                    extra.append({k: 1.0, q: 1.0, ("S", ax, "mid"): -2.0})
        m.x[("S", ax, "mid")] = (lo[ax] + hi[ax]) / 2
        for k, x in st:
            if abs(x - (lo[ax] + hi[ax]) / 2) < 1e-3:
                extra.append({k: 1.0, ("S", ax, "mid"): -1.0})
    f2, _ = m.fixed(conv + [r for _, r in exp] + extra)
    return sum(1 for f in m.features if any(not is_fixed(k) for k in f["vars"]) and all(f2(k) for k in f["vars"]))


def views_row(m, sheet, an):
    """Every feature with a true shape has a view square to it, from the side it opens on; every flat view earns
    its place by carrying a dimension or being the only one to show some feature's shape."""
    if not an["oriented"]:
        return row("not measured")
    vs = {n: v for n, v in an["views"].items()}
    need = [f for f in m.features if f["kind"] in ("hole", "boss", "arc", "corner", "slanted")]
    small = {q[2] for q in an["binder"]._legs() if abs(q[0][0] - q[0][1]) < 2e-3}
    need = [f for f in need if "slant%s" % f.get("inc") not in small]       # "C2" tells a 45 degree chamfer whole
    lost, only = [], {}
    for f in need:
        ok = []
        for n, v in vs.items():
            if v.w != f["w"]:
                continue
            h = next((h for h in m.t["holes"] if h["id"] == f.get("hole")), None)
            if h and not h["thru"] and v.kind != "section" and v.toward not in h["open"]:
                continue
            ok.append(n)
        # a turned size is also fully told from the side by a diameter dimension
        side = any(r.get("var") in f["vars"] and d.get("round") for d, r in zip(sheet["dims"], an["bound"]))
        if not ok and not side:
            lost.append(f)
        if len(ok) == 1:
            only.setdefault(ok[0], []).append(f["name"])
    used = {d["view"] for d in sheet["dims"]}
    flat = [n for n, v in vs.items() if v.kind == "ortho"]
    idle = [n for n in flat if n not in used and n not in only]
    a = (len(need) - len(lost)) / len(need) if need else 1
    b = (len(flat) - len(idle)) / len(flat) if flat else 1
    return row("fail" if lost or idle else "pass", round(100 * min(a, b)),
               ["no view shows the true shape of " + x for x in names(lost)] +
               ["view %s carries no dimension and shows nothing new" % n for n in idle])


def sections_row(m, sheet, an):
    """An inside step or a blind depth is told by a section with the size on it, or by a complete callout.
    One told only by lines drawn hidden is a finding."""
    inner = []
    for h in m.t["holes"]:
        cyl = [s for s in h["steps"] if "cyl" in s]
        if not h["thru"] or len({round(q["r"], 3) for q in cyl}) > 1:
            inner.append((h, next(f for f in m.features if f.get("hole") == h["id"])))
    if not inner:
        return row("not applicable", findings=["no blind or stepped holes"])
    if not an["oriented"]:
        return row("not measured")
    bad = []
    for h, f in inner:
        told = False
        for d, r in zip(sheet["dims"], an["bound"]):
            v = an["views"].get(d["view"])
            if v is None or r["status"] == "unresolved":
                continue
            full = [x for x in [r.get("row", {})] + r.get("rows", []) if x]
            if any(k in x for x in full for k in f["depth"]):
                if d["kind"] == "dia" or v.kind in ("section", "detail"):
                    told = True
        if not told:
            bad.append(f)
    return row("fail" if bad else "pass", round(100 * (len(inner) - len(bad)) / len(inner)),
               ["depth of %s is not told by a section or a callout" % x for x in names(bad)])


def callouts_row(m, sheet, an):
    """Each set of like holes: diameter, how many, how deep, and its counterbore or countersink."""
    sets = {}
    for f in m.features:
        if f["kind"] == "hole":
            sets.setdefault((f["w"], tuple(sorted(map(str, f["sizes"])))), []).append(f)
    if not sets:
        return row("not applicable", findings=["no holes"])
    bad = 0
    out = []
    n_called = 0
    for (w, _), fs in sets.items():
        h = next(h for h in m.t["holes"] if h["id"] == fs[0]["hole"])
        hv = set(fs[0]["sizes"])
        ids = {f["hole"] for f in fs}
        uses = [(d, r) for d, r in zip(sheet["dims"], an["bound"]) if r.get("var") in hv
                and (r.get("hole") in ids or r.get("feat") in {s.get("cyl") for q in m.t["holes"] if q["id"] in ids
                                                               for s in q["steps"]})]
        nm = "%d x %s" % (len(fs), fs[0]["name"].split(" at ")[0].split(" ", 1)[1])
        if not uses:
            continue                        # G3 owns a hole with no callout at all
        n_called += 1
        lack = []
        n = sum(d.get("n", 1) for d, r in uses if r.get("var") == uses[0][1]["var"])
        if len(fs) > 1 and not any(d.get("n") for d, _ in uses) and n < len(fs):
            lack.append("how many is not said")
        deep = any(d.get("thru") or d.get("depth") or d.get("thd") for d, _ in uses) or any(
            d["kind"] == "linear" and any(k in r.get("row", {}) for k in fs[0]["depth"]) for d, r in
            zip(sheet["dims"], an["bound"]))
        shown = len([1 for v in an["views"].values()]) and h["thru"]
        if not deep and not shown:
            lack.append("depth is not said")
        for d, r in uses:
            for c in r.get("claims", []):
                if c["status"] == "through":
                    lack.append("depth %s is printed on a hole that goes right through %.4g" % (c["printed"], c["true"]))
        if any(s.get("role") == "countersink" and s["big"] not in {k for _, q in explicit_rows(sheet, an) for k in q}
               for s in h["steps"]):
            lack.append("countersink is not given")
        if lack:
            bad += 1
            out.append("%s: %s" % (nm, "; ".join(dict.fromkeys(lack))))
    if not n_called:
        return row("not measured", findings=["no hole callout to judge (see G3)"])
    return row("fail" if bad else "pass", round(100 * (n_called - bad) / n_called), out,
               threads="a thread is not in the STEP, so its size is taken from the sheet, not checked")


def _fcf_ok(text, datums):
    """`position 0.1 M A B`: a known symbol, one value, and only datums the sheet defines."""
    p = text.split()
    known = {"flatness", "straightness", "circularity", "cylindricity", "parallelism", "perpendicularity",
             "angularity", "position", "concentricity", "symmetry", "profile", "surface_profile", "runout",
             "total_runout"}
    if len(p) < 2 or p[0] not in known:
        return False
    try:
        float(p[1].lstrip("Ø"))
    except ValueError:
        return False
    refs = [x for x in p[2:] if len(x) == 1 and x.isupper() and x not in ("M", "L", "P")]
    defined = {x.split()[0] for x in datums}
    if p[0] in ("flatness", "straightness", "circularity", "cylindricity"):
        return not refs
    if p[0] in ("parallelism", "perpendicularity", "angularity", "concentricity", "symmetry", "runout",
                "total_runout") and not refs:
        return False
    return all(r in defined for r in refs)


def agree(t, sheet, an, conv, exp, human):
    """What the human sheet fixes that ours also fixes, and the reverse; then views and sections side by side.
    The human sheet is a comparison, not the truth: a difference is something to look at."""
    ha = analyse(t, human)
    he = explicit_rows(human, ha)
    hc = convention_rows(human, ha)
    ours = conv + [r for _, r in exp]
    theirs = hc + [r for _, r in he]

    def said(rows, into, dims):
        lack = {i for i, r in rows if not dependent(into, r)}
        idx = {i for i, _ in rows}
        return len(idx) - len(lack), len(idx), [dims[i]["text"] for i in sorted(lack)]
    a, na, la = said(he, ours, human["dims"])
    b, nb, lb = said(exp, theirs, sheet["dims"])

    def count(s, k):
        return sum(1 for v in s["views"].values() if v["kind"] == k)
    if not na:
        return row("not measured", findings=["no human dimension could be tied to the part"])
    sec = (count(sheet, "section"), count(human, "section"))
    f = ["the human sheet gives %s, ours does not" % x for x in la[:15]]
    if sec[0] < sec[1]:
        f.append("%d section(s) on ours, %d on the human sheet" % sec)
    return row("fail" if la or sec[0] < sec[1] else "pass", round(100 * a / na), f, human_facts=na, shared=a,
               ours_alone=lb[:20], ours_facts=nb, views=[count(sheet, "ortho"), count(human, "ortho")], sections=sec)


def load_sheet(path):
    if path.lower().endswith(".svg"):
        import svg
        return svg.read(path)
    return parse_text(path)


def run(step, path, human=None, seconds=None, files=None, final=False):
    guard.allow(step=step, final=final)
    guard.allow(part_id=os.path.basename(path), final=final)
    s = load_sheet(path)
    guard.allow(part_id=s["id"] or "", final=final)
    h = parse_text(human) if human and os.path.isfile(human) else None
    return score(truth.read(step, final), s, h, seconds, files)


def show(r):
    out = ["%s  dims %d  worst %s=%s  gates failed %s  not measured %s" % (
        r["id"], r["dims"], r["worst"][0], r["worst"][1], r["gates_failed"], r["gates_not_measured"])]
    for k, v in r["rows"].items():
        out.append("%-4s %-15s %4s  %s" % (k, v["status"], "" if v["score"] is None else v["score"],
                                          " | ".join(v["findings"][:8])))
        for q in ("unresolved", "rounded"):
            if v.get(q):
                out.append("        %s: %s" % (q, " | ".join(v[q][:12])))
    return "\n".join(out)


def main():
    import argparse
    ap = argparse.ArgumentParser()
    ap.add_argument("step")
    ap.add_argument("sheet")
    ap.add_argument("--human")
    ap.add_argument("--seconds", type=float)
    ap.add_argument("--out")
    ap.add_argument("--final", action="store_true", help="allow held-out parts: for the one run at the end")
    a = ap.parse_args()
    try:
        r = run(a.step, a.sheet, a.human, a.seconds, None, a.final)
    except guard.HeldOut as e:
        sys.exit("REFUSED: %s" % e)
    if a.out:
        with open(a.out, "w", encoding="utf-8") as f:
            json.dump(r, f, indent=1, ensure_ascii=False, default=str)
    sys.stdout.reconfigure(encoding="utf-8")
    print(show(r))


if __name__ == "__main__":
    main()
