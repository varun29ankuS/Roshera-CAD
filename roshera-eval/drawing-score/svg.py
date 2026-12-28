#!/usr/bin/env python3
"""Read a Roshera sheet the way a person does: the printed text and where the lines are, in sheet millimetres.

Only the SVG is read. `summary.json`, the certificate, the face numbers behind a dimension and the hole table's
stored diameters are our own kernel's report and are never opened here, so a sheet cannot vouch for itself.
"""
import math
import os
import re
import xml.etree.ElementTree as ET

from sheet import add, new_sheet

NUM = r"\d+(?:\.\d+)?"
CAP = 0.70                      # capital height of a sans-serif face per em
AXES = {"Front": ("+X", "+Y"), "Rear": ("-X", "+Y"), "Top": ("+X", "-Z"), "Bottom": ("+X", "+Z"),
        "Right": ("-Z", "+Y"), "Left": ("+Z", "+Y")}
PAPER = {(841, 1189): "A0", (594, 841): "A1", (420, 594): "A2", (297, 420): "A3", (210, 297): "A4"}
_font = {}


def _off(p, box):
    """How far `p` is from the letters whose corners are `box`."""
    xs, ys = [x for x, _ in box], [y for _, y in box]
    return math.hypot(max(min(xs) - p[0], 0, p[0] - max(xs)), max(min(ys) - p[1], 0, p[1] - max(ys)))


def _tag(e):
    return e.tag.split("}")[-1]


def _text(e):
    return "".join(e.itertext()).strip()


def _width(s, size):
    """Printed width from Arial's own metrics (the sheet says sans-serif), 0.55 em a letter when Arial is absent."""
    try:
        from PIL import ImageFont
        if "f" not in _font:
            _font["f"] = ImageFont.truetype("arial.ttf", 100)
        return _font["f"].getlength(s) * size / 100
    except (ImportError, OSError):
        return 0.55 * size * len(s)


def _sizes(root):
    css = "".join(e.text or "" for e in root.iter() if _tag(e) == "style")
    out = {}
    for sel, body in re.findall(r"\.([\w-]+)\s*\{([^}]*)\}", css):
        m = re.search(r"font(?:-size)?\s*:[^;]*?([\d.]+)px", body)
        if m:
            out[sel] = float(m.group(1))
        if re.search(r"text-anchor:\s*middle", body):
            _Txt.middle.add(sel)
    return out, css


def _pts(e):
    v = [float(x) for x in re.findall(r"-?\d+(?:\.\d+)?", e.get("points", ""))]
    return list(zip(v[::2], v[1::2]))


class _Txt:
    middle = set()              # classes the sheet's own style centres

    def __init__(self, e, sizes):
        self.cls = (e.get("class") or "").split()
        self.s = _text(e)
        m = re.search(r"font-size\s*:\s*([\d.]+)px", e.get("style") or "")
        self.size = float(m.group(1)) if m else next(
            (v for c, v in reversed(list(sizes.items())) if c in self.cls), 3.6)      # the later rule wins
        x, y = float(e.get("x", 0)), float(e.get("y", 0))
        w = _width(self.s, self.size)
        middle = any(c in self.middle for c in self.cls)
        x0 = x - w / 2 if middle else x
        box = [(x0, y - CAP * self.size), (x0 + w, y - CAP * self.size), (x0 + w, y), (x0, y)]
        r = re.search(r"rotate\(\s*(-?[\d.]+)[ ,]+(-?[\d.]+)[ ,]+(-?[\d.]+)", e.get("transform") or "")
        if r:
            a, cx, cy = math.radians(float(r.group(1))), float(r.group(2)), float(r.group(3))
            box = [(cx + (p - cx) * math.cos(a) - (q - cy) * math.sin(a),
                    cy + (p - cx) * math.sin(a) + (q - cy) * math.cos(a)) for p, q in box]
        self.box = box
        self.c = (sum(p for p, _ in box) / 4, sum(q for _, q in box) / 4)


def read(path):
    root = ET.parse(path).getroot()
    sizes, css = _sizes(root)
    s = new_sheet(os.path.basename(os.path.dirname(os.path.abspath(path))), "mm")
    W, H = (float(re.match(r"[\d.]+", root.get(k)).group(0)) for k in ("width", "height"))
    s["size"] = [W, H]
    s["paper"] = PAPER.get((round(min(W, H)), round(max(W, H))))
    views, outlines, texts, circles, marks, strokes = [], [], [], [], [], []
    s["invented"], fields, notes = [], [], []
    has = {"frame": False, "title block": False, "projection symbol": False}
    pend_l, pend_a = [], []         # the lines and arrows drawn before a dimension's text belong to it
    raw_dims, plates, labels, tags, table, tag_leaders, details = [], [], [], [], [], [], []
    datum = None
    for e in root:
        t, cls = _tag(e), (e.get("class") or "").split()
        if t == "g" and "view" in cls:
            m = re.search(r"translate\((-?[\d.]+)[ ,]+(-?[\d.]+)\)\s*scale\((-?[\d.]+)[ ,]+(-?[\d.]+)\)", e.get("transform"))
            tx, ty, sx, sy = map(float, m.groups())
            segs, rims = [], []
            for q in e:
                if _tag(q) == "circle":         # every drawn rim, and whether it is in plain sight
                    rims.append((tx + sx * float(q.get("cx")), ty + sy * float(q.get("cy")),
                                 abs(sx) * float(q.get("r")), "hidden" not in (q.get("class") or "")))
                if "hidden" in (q.get("class") or "") or "hatch" in (q.get("class") or ""):
                    continue
                if _tag(q) == "polyline":
                    segs.append([(tx + sx * a, ty + sy * b) for a, b in _pts(q)])
                elif _tag(q) == "circle":
                    cx, cy, r = tx + sx * float(q.get("cx")), ty + sy * float(q.get("cy")), abs(sx) * float(q.get("r"))
                    circles.append((len(views), cx, cy, r))
                    segs.append([(cx + r * math.cos(k * math.pi / 24), cy + r * math.sin(k * math.pi / 24))
                                 for k in range(49)])
                elif _tag(q) == "line" and "centerline" in (q.get("class") or ""):
                    a, b = (tx + sx * float(q.get("x1")), ty + sy * float(q.get("y1"))), \
                           (tx + sx * float(q.get("x2")), ty + sy * float(q.get("y2")))
                    marks.append((len(views), a, b))
            pts = [p for g in segs for p in g]
            box = [min(p[0] for p in pts), min(p[1] for p in pts), max(p[0] for p in pts), max(p[1] for p in pts)] \
                if pts else None
            views.append(dict(proj=e.get("data-projection"), box=box, k=abs(sx), rims=rims))
            if e.get("data-projection") != "Isometric":
                outlines += segs
                # printed widths: the view's own, else the stylesheet's, times its scale
                hid = next((q.get("stroke-width") for q in e if "hidden" in (q.get("class") or "")), None)
                strokes.append((abs(sx), e.get("stroke-width"), hid))
        elif t == "g" and "title-block" in cls:
            has["title block"] = True
            for q in e:
                if _tag(q) == "text":
                    x = _Txt(q, sizes)
                    texts.append(x)
                    fields.append(x)
        elif t == "g" and "projection-symbol" in cls:
            has["projection symbol"] = e.get("data-projection")
        elif t == "line" and "dim-line" in cls:
            pend_l.append(((float(e.get("x1")), float(e.get("y1"))), (float(e.get("x2")), float(e.get("y2")))))
        elif t == "polygon" and "dim-arrow" in cls:
            p = _pts(e)
            if len(p) >= 3 and max(math.dist(p[0], q) for q in p) > 1e-6:
                pend_a.append(p[0])
        elif t == "text":
            x = _Txt(e, sizes)
            if "watermark" in cls:
                continue
            texts.append(x)
            if "dim-text" in cls:
                raw_dims.append((x, pend_l, pend_a))
                pend_l, pend_a = [], []
            elif "label" in cls:
                labels.append(x)
            elif "hole-tag" in cls:
                tags.append(x)
            elif "hole-table-text" in cls:
                table.append((float(e.get("x")), float(e.get("y")), x.s))
            elif "cutting-plane-label" in cls:
                plates.append((x.s, x.c))
            elif "notes-strip" in cls:
                notes.append(x.s.strip())
        elif t == "line" and "cutting-plane" in cls:
            plates += [(None, (float(e.get("x1")), float(e.get("y1")))), (None, (float(e.get("x2")), float(e.get("y2"))))]
        elif t == "line" and "datum-marker" in cls:
            datum = ((float(e.get("x1")) + float(e.get("x2"))) / 2, (float(e.get("y1")) + float(e.get("y2"))) / 2)
        elif t in ("line", "polyline") and "hole-tag-leader" in cls:
            p = _pts(e) if t == "polyline" else [(float(e.get("x1")), float(e.get("y1"))),
                                                 (float(e.get("x2")), float(e.get("y2")))]
            tag_leaders.append(p)
        elif t == "rect" and "frame" in cls:
            has["frame"] = [float(e.get(k)) for k in ("x", "y", "width", "height")]

    # a note may be broken over lines: it ends at its full stop
    for note in re.split(r"(?<=\.)\s+", " ".join(notes)):
        if "TOLERANCE" in note.upper() and "CONFIRM" not in note.upper():
            s["invented"].append("note: " + note)

    # ── views, named by their printed labels ─────────────────────────────
    names = {}
    for i, v in enumerate(views):
        if v["proj"] in AXES and v["box"]:
            names[i] = v["proj"].upper()
            r, u = AXES[v["proj"]]
            s["views"][names[i]] = {"kind": "ortho", "box": v["box"], "r": r, "u": u, "rims": v["rims"], "named": True}
        elif v["proj"] == "Isometric":
            s["views"]["ISO"] = {"kind": "iso"}

    s["scale"] = {n: views[i]["k"] for i, n in names.items()}

    def view_of(p):
        best = None
        for i, n in names.items():
            x0, y0, x1, y1 = views[i]["box"]
            d = math.hypot(max(x0 - p[0], 0, p[0] - x1), max(y0 - p[1], 0, p[1] - y1))
            if best is None or d < best[0]:
                best = (d, i)
        return best[1] if best else None
    extent = {}                     # the part's size along each sheet axis, from the plain views
    for i, v in enumerate(views):
        if v["proj"] in AXES and v["box"]:
            r, u = AXES[v["proj"]]
            extent.setdefault(r[1], (v["box"][2] - v["box"][0]) / v["k"])
            extent.setdefault(u[1], (v["box"][3] - v["box"][1]) / v["k"])
    custom = [i for i, v in enumerate(views) if v["proj"] == "Custom" and v["box"]]
    for i in custom:
        lab = min(labels, key=lambda x: math.dist(x.c, (views[i]["box"][0], views[i]["box"][1])), default=None)
        nm = re.sub(r"\s*\(.*", "", lab.s) if lab else "CUSTOM"
        letter = nm.split()[-1].split("-")[0] if nm.startswith("SECTION") else None
        pts = [p for l, p in plates if l == letter] or [p for l, p in plates if l is None]
        if letter and pts:
            par = view_of((sum(p[0] for p in pts) / len(pts), sum(p[1] for p in pts) / len(pts)))
            r, u = AXES[views[par]["proj"]]
            wide = max(p[0] for p in pts) - min(p[0] for p in pts)
            tall = max(p[1] for p in pts) - min(p[1] for p in pts)
            n = u[1] if wide > tall else r[1]           # the cut is square to this axis of the sheet
            ax = {"X": ("+Z", "+Y"), "Z": ("+X", "+Y"), "Y": ("+X", "+Z")}[n]
            # drawn upright or lying down: the outline's own length and height say which
            bx = views[i]["box"]
            got = ((bx[2] - bx[0]) / views[i]["k"], (bx[3] - bx[1]) / views[i]["k"])
            if all(q[1] in extent for q in ax):
                e = [extent[q[1]] for q in ax]
                if abs(got[0] - e[1]) + abs(got[1] - e[0]) < abs(got[0] - e[0]) + abs(got[1] - e[1]) - .5:
                    ax = ax[::-1]
            deep = next(q[1] for q in ax if q != "+Y") if n != "Y" else "Z"
            s["views"][nm] = {"kind": "section", "box": bx, "r": ax[0], "u": ax[1], "deep": deep}
            names[i] = nm
        else:
            s["views"][nm] = {"kind": "other", "why": "a detail or custom view this reader does not place"}

    # ── dimensions ───────────────────────────────────────────────────────
    ords = []
    for x, lines, arrows in raw_dims:
        txt = x.s.replace(",", ".").strip()
        # extension lines start at the part; a leader starts at its arrow
        ends = [l[0] for l in lines] or [x.c]
        starts = arrows if len(arrows) == 1 else ends[:2]
        vi = min((view_of(p) for p in starts), key=lambda i: sum(
            math.dist(p, (min(max(p[0], views[i]["box"][0]), views[i]["box"][2]),
                          min(max(p[1], views[i]["box"][1]), views[i]["box"][3]))) for p in starts)) if names else None
        if vi is None:
            continue
        if not arrows and lines and re.fullmatch(NUM, txt):         # an ordinate: a bare number on a bent line
            a, b = lines[0]
            ords.append((names[vi], "h" if abs(a[0] - b[0]) < abs(a[1] - b[1]) else "v", txt, a))
            continue
        _dimension(s, names[vi], txt, x, starts, arrows)
    for n, d, txt, a in ords:
        j = 0 if d == "h" else 1
        zero = next((q[3][j] for q in ords if q[0] == n and q[1] == d and float(q[2]) == 0), None)
        if float(txt) == 0:
            continue
        if zero is None:
            s["unreadable"].append("ordinate %s in %s: no zero is marked" % (txt, n))
        else:
            add(s, "linear", n, txt, dir=d, p=[zero, a[j]], ordinate=True)
    s["n_dim_texts"] = len(raw_dims)

    # ── hole table: each row is a callout at its tag, and two ordinates from the marked zero ──
    rows = {}
    for px, py, w in table:
        rows.setdefault(round(py, 1), []).append((px, w))
    for y in sorted(rows)[1:]:
        c = [w for _, w in sorted(rows[y])]
        tg = next((g for g in tags if c[0] in re.split(r"\s*,\s*", g.s)), None)
        if tg is None or len(c) < 4:
            s["unreadable"].append("hole table row %s: its tag is on no view" % " ".join(c))
            continue
        vi = view_of(tg.c)
        led = next((l for l in tag_leaders if min(_off(p, tg.box) for p in l) < 5), None)
        spot = max(led, key=lambda p: math.dist(p, tg.c)) if led else tg.c
        # a reader finds the hole by its tag and by X and Y from the 0,0 mark; when a circle is there, that is it
        at, nums = None, [float(q) for q in c[1:3] if re.fullmatch("-?" + NUM, q)]
        if datum and len(nums) == 2 and view_of(datum) == vi:
            k = views[vi]["k"]
            xy = (datum[0] + nums[0] * k, datum[1] - nums[1] * k)
            seen = [(i, (cx, cy)) for i, cx, cy, _ in circles] + [
                (i, ((a[0] + b[0]) / 2, (a[1] + b[1]) / 2)) for i, a, b in marks]       # a hidden hole shows its cross
            if any(i == vi and math.dist(q, xy) < 0.6 for i, q in seen) and math.dist(xy, spot) < 20:
                at = xy
        if at is None:
            # else the smallest circle the tag stands in, or one it nearly touches
            ins = min(((r, cx, cy) for i, cx, cy, r in circles if i == vi and math.dist((cx, cy), spot) < r), default=None)
            # (from its letters to the circle's line, as the eye measures: a tag beside a small hole)
            xs, ys = [p for p, _ in tg.box], [q for _, q in tg.box]
            reach = lambda cx, cy, r: (math.dist((cx, cy), spot) if led else abs(math.hypot(
                max(min(xs) - cx, 0, cx - max(xs)), max(min(ys) - cy, 0, cy - max(ys))) - r))
            near = min(((reach(cx, cy, r), cx, cy) for i, cx, cy, r in circles if i == vi), default=None)
            at = ins[1:] if ins else near[1:] if near and near[0] < 2.5 else spot
        _dimension(s, names[vi], "1× %s %s" % (c[3], c[4] if len(c) > 4 and c[4] != "—" else ""), tg, [at], [at],
                   table=True)
        if datum:
            for d, val, p0, p1 in (("h", c[1], datum[0], at[0]), ("v", c[2], datum[1], at[1])):
                if re.fullmatch("-?" + NUM, val):
                    if abs(float(val)) > 1e-9:
                        add(s, "linear", names[vi], val.lstrip("-"), dir=d, p=[p0, p1], table=True, ordinate=True)
                elif val not in ("—", "-", ""):         # a dash gives no position: G4 finds the hole free
                    s["unreadable"].append("hole table %s of %s: %s" % (d, c[0], val))

    # ── a centreline counts as symmetry only when it runs through the whole outline ──
    for i, a, b in marks:
        if i not in names:
            continue
        x0, y0, x1, y1 = views[i]["box"]
        if abs(a[0] - b[0]) < 1e-6 and min(a[1], b[1]) <= y0 + .3 and max(a[1], b[1]) >= y1 - .3:
            s["centrelines"].append({"view": names[i], "dir": "v", "at": a[0]})
        elif abs(a[1] - b[1]) < 1e-6 and min(a[0], b[0]) <= x0 + .3 and max(a[0], b[0]) >= x1 - .3:
            s["centrelines"].append({"view": names[i], "dir": "h", "at": a[1]})

    for i, f in enumerate(fields):
        if "field-label" in f.cls and "TOLERANCE" in f.s.upper() and i + 1 < len(fields) and \
                "CONFIRM" not in fields[i + 1].s.upper() and fields[i + 1].s not in ("—", "-", ""):
            s["invented"].append("title block: %s %s" % (f.s, fields[i + 1].s))
    s["texts"] = [dict(cls=x.cls[0] if x.cls else "?", cap=CAP * x.size, s=x.s) for x in texts if x.s]
    s["overlaps"] = _overlaps(texts, raw_dims, outlines, has["frame"], [m[1:] for m in marks if views[m[0]]["proj"] != "Isometric"])
    s["checks"] = _checks(s, has, css, fields, views, strokes, raw_dims)
    s["views"] = {n: v for n, v in s["views"].items()}
    return s


def _dimension(s, view, txt, x, starts, arrows, **extra):
    k = dict(extra)
    if txt.startswith("(") and txt.endswith(")"):
        k["ref"], txt = True, txt[1:-1]
    if "TO CONFIRM" in txt.upper() or txt.endswith("TBC"):
        k["tc"] = True
    m = re.match(r"^(\d+)\s*[×xX]\s*(?=[ØRSM∠\d(])", txt)
    if m and not re.match(r"^%s\s+×\s*%s°" % (NUM, NUM), txt):       # "9× 90°" counts, "0.5 × 45°" is a chamfer
        k["n"], txt = int(m.group(1)), txt[m.end():]
    tol = re.search(r"±\s*(%s)" % NUM, txt)
    if tol:
        k["tol"] = [-float(tol.group(1)), float(tol.group(1))]
    else:
        tol = re.search(r"\+(%s)\s*/?\s*[-−](%s)" % (NUM, NUM), txt)
        if tol:
            k["tol"] = [-float(tol.group(2)), float(tol.group(1))]
    at = list(arrows[0] if arrows else starts[0])
    v = re.search(NUM, txt)
    if not v:
        add(s, "unknown", view, "0", p=at, raw=txt)
        return
    val = v.group(0)
    if re.match(r"^S?[Ø]", txt):
        if "PCD" in txt and len(arrows) == 2:
            d = "h" if abs(arrows[0][1] - arrows[1][1]) < abs(arrows[0][0] - arrows[1][0]) else "v"
            j = 0 if d == "h" else 1
            add(s, "pcd", view, val, p=at, dir=d, span=[arrows[0][j], arrows[1][j]], raw=txt, **k)
            return
        if "PCD" in txt:
            add(s, "pcd", view, val, p=at, raw=txt, **k)
            return
        if txt.startswith("S"):
            add(s, "sphere", view, val, p=at, raw=txt, **k)
            return
        up = txt.upper()
        if "THRU" in up:
            k["thru"] = True
        q = re.search(r"⌴\s*Ø?\s*(%s)(?:\s*↧\s*(%s))?" % (NUM, NUM), txt)
        if q:
            k["cb"] = [float(q.group(1)), float(q.group(2)) if q.group(2) else None]
            txt = txt.replace(q.group(0), "")
        q = re.search(r"⌵\s*Ø?\s*(%s)(?:\s*×\s*(%s)°)?" % (NUM, NUM), txt)
        if q:
            k["cs"] = [float(q.group(1)), float(q.group(2)) if q.group(2) else None]
        q = re.search(r"↧\s*(%s)" % NUM, txt)
        if q:
            k["depth"] = float(q.group(1))
        q = re.search(r"M%s(?:[×x]%s)?(?:-\w+)?" % (NUM, NUM), txt)
        if q:
            k["th"] = q.group(0)
        if len(arrows) == 2 and math.dist(*arrows) > 1e-6:
            _line(s, view, val, starts, arrows, round=True, raw=txt, **k)
        else:
            add(s, "dia", view, val, p=at, raw=txt, **k)
    elif re.match(r"^R\s*%s" % NUM, txt):
        add(s, "rad", view, val, p=at, raw=txt, **k)
    elif re.match(r"^%s\s*×\s*%s°" % (NUM, NUM), txt):
        add(s, "chamfer", view, val, p=at, raw=txt, **k)
    elif re.match(r"^C%s" % NUM, txt):
        add(s, "chamfer", view, val, p=at, raw=txt, **k)
    elif re.match(r"^∠?\s*%s°" % NUM, txt):
        # an arc has an arrow on each of its two lines; either may be the slanted face
        add(s, "angle", view, val, p=at, raw=txt, **(dict(k, p2=list(arrows[1])) if len(arrows) == 2 else k))
    elif re.match(r"^M%s" % NUM, txt):
        add(s, "dia", view, txt.split()[0], p=at, raw=txt, **k)
    elif re.match(r"^%s\s*\(=\s*(%s)\)$" % (NUM, NUM), txt) and k.get("n"):
        n = k.pop("n")
        total = re.search(r"=\s*(%s)" % NUM, txt).group(1)
        # the arrows span one pitch or the whole run: the drawn length says which number they carry
        lo, hi = sorted((float(val), float(total)))
        one = abs(math.dist(*arrows[:2]) / s["scale"].get(view, 1) - lo) < abs(math.dist(*arrows[:2]) / s["scale"].get(
            view, 1) - hi) if len(arrows) >= 2 else False
        d = _line(s, view, val if one else total, starts, arrows, raw=txt, **k)
        if d["kind"] == "linear":
            s["equal"].append({"view": view, "dir": d["dir"], "n": n, "pitch": float(val)})
    elif re.match(r"^%s(\s|$|±|\+)" % NUM, txt) and len(arrows) >= 2:
        _line(s, view, val, starts, arrows, raw=txt, **k)
    else:
        add(s, "unknown", view, val, p=at, raw=txt, **k)


def _line(s, view, val, starts, arrows, **k):
    a, b = arrows[:2]
    if abs(a[1] - b[1]) < 0.02 * abs(a[0] - b[0]) + 1e-6:
        return add(s, "linear", view, val, dir="h", p=[a[0], b[0]], **k)
    if abs(a[0] - b[0]) < 0.02 * abs(a[1] - b[1]) + 1e-6:
        return add(s, "linear", view, val, dir="v", p=[a[1], b[1]], **k)
    p, q = starts[:2] if len(starts) >= 2 else (a, b)
    return add(s, "aligned", view, val, p=[*p, *q], **k)


def _overlaps(texts, dims, outlines, frame, marks):
    from shapely.geometry import LineString, Polygon
    from shapely.strtree import STRtree
    out = []
    # a hair off each side, so touching neighbours are not called an overlap
    boxes = [Polygon(x.box).buffer(-0.15) for x in texts]
    keep = [i for i, b in enumerate(boxes) if not b.is_empty and texts[i].cls[:1] != ["zone"]]
    tree = STRtree([boxes[i] for i in keep])
    for n, i in enumerate(keep):
        for m in tree.query(boxes[i]):
            if m > n and boxes[i].intersects(boxes[keep[m]]):
                out.append("text %r over text %r" % (texts[i].s, texts[keep[m]].s))
    own = {id(x): n for n, (x, _, _) in enumerate(dims)}
    segs = [(n, LineString(l)) for n, (_, ls, _) in enumerate(dims) for l in ls if math.dist(*l) > 1e-6]
    st = STRtree([g for _, g in segs]) if segs else None
    geo = [LineString(g) for g in outlines if len(g) > 1]
    gt = STRtree(geo) if geo else None
    cen = [LineString(l) for l in marks if math.dist(*l) > 1e-6]
    ct = STRtree(cen) if cen else None
    for i in keep:
        if texts[i].cls[:1] in (["field-label"], ["field-value"]):
            continue
        if st is not None:
            hit = {segs[m][0] for m in st.query(boxes[i]) if segs[m][0] != own.get(id(texts[i]))
                   and segs[m][1].intersects(boxes[i])}
            for m in sorted(hit):
                out.append("line of %r through text %r" % (dims[m][0].s, texts[i].s))
        if gt is not None and any(geo[m].intersects(boxes[i]) for m in gt.query(boxes[i])):
            out.append("part outline through text %r" % texts[i].s)
        if ct is not None and any(cen[m].intersects(boxes[i]) for m in ct.query(boxes[i])):
            out.append("centreline through text %r" % texts[i].s)
        if frame:
            x, y, w, h = frame
            if any(not (x - .1 <= p <= x + w + .1 and y - .1 <= q <= y + h + .1) for p, q in texts[i].box):
                out.append("text %r runs out of the frame" % texts[i].s)
    return out


def _checks(s, has, css, fields, views, strokes, dims):
    def width(sel):
        m = re.search(re.escape(sel) + r"\s*\{[^}]*stroke-width:\s*([\d.]+)", css)
        return float(m.group(1)) if m else None
    vis, hid = width(".view polyline"), width(".view polyline.hidden")
    wide = [(float(a) if a else vis or 0) * k for k, a, _ in strokes]
    pairs = [(float(a or 0) or vis or 0, float(b or 0) or hid or 0) for _, a, b in strokes if (b or hid)]
    lab = " ".join(f.s.upper() for f in fields if "field-label" in f.cls)
    by = {v["proj"]: v["box"] for v in views if v["box"]}
    c = {
        "frame drawn, ISO 5457 margins": bool(has["frame"]) and has["frame"][0] >= 20 - .01 and has["frame"][1] >= 10 - .01,
        "title block drawn": bool(has["title block"]),
        "title block names the ISO 7200 fields (title, number, date, created, approved)": all(
            w in lab for w in ("TITLE", "DRAWING NO", "DATE", "CREATED", "APPROVED")),
        "projection symbol drawn": bool(has["projection symbol"]),
        "wide and narrow lines 2:1 (ISO 128)": bool(pairs) and all(
            b and abs(a / b - 2) < .1 for a, b in pairs),
        # a line drawn inside a scaled view prints that much thicker, unless its width allows for it
        "outlines 0.35 to 0.7 mm wide on paper at every view scale (ISO 128)": bool(wide) and (
            "non-scaling-stroke" in css or all(0.35 <= w <= 0.71 for w in wide)),
        "no trailing zeros": not any(re.search(r"\.\d*0(?!\d)", x.s) for x, _, _ in dims),
    }
    f = by.get("Front")
    if f:
        sym = has["projection symbol"]
        if "Top" in by:
            t = by["Top"]
            c["top view in line with the front view"] = abs((t[0] + t[2]) - (f[0] + f[2])) < 1.0
            if sym:
                c["views placed as the symbol says"] = (t[1] < f[1]) == (sym == "third")
        if "Right" in by:
            r = by["Right"]
            c["side view in line with the front view"] = abs((r[1] + r[3]) - (f[1] + f[3])) < 1.0
    return c


if __name__ == "__main__":
    import json
    import sys
    sys.stdout.reconfigure(encoding="utf-8")
    q = read(sys.argv[1])
    for d in q["dims"]:
        print(d)
    print(json.dumps({k: q[k] for k in ("paper", "views", "centrelines", "equal", "invented", "checks", "unreadable",
                                        "overlaps")}, indent=1, ensure_ascii=False))
