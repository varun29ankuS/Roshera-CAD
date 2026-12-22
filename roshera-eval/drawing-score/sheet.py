#!/usr/bin/env python3
"""The one neutral sheet every scorer row reads. Two writers fill it:

  parse_text(path)   a human drawing transcribed by eye (`human/<id>.txt`), coordinates in image pixels
  svg.py             a Roshera SVG, coordinates in sheet millimetres

A transcription is one statement a line; `#` starts a comment.

  id <part>                      paper A4            proj first|third    projsym yes|no
  view V1 ortho|section x0 y0 x1 y1 +X +Y [partial]  box of the part outline, and which way right and up point
                                 in the sheet frame (+X +Y is the main view; its viewer looks from +Z)
  view D1 detail k cx cy pcx pcy V1   a detail k times the size of V1: detail point c shows V1 point pc
  view I iso
  broken V1 h 189:0 321:200 911:1180  a view with break lines: place on the sheet : distance from the outline's start
                                 as printed. A wrong printed value then meets no feature and is still reported.
  h V1 100 x1 x2 | v V1 120 y1 y2     linear dimension and the two places it runs between
  hd / vd                             the same, printed with a diameter sign (or M..) across a round feature
  a V1 12.5 x1 y1 x2 y2               aligned dimension
  oh V1 0@253 6.0@410 ... | ov ...    ordinates, the zero first
  d V1 7 x y [n=4] [thru] [depth=8] [cb=11/6.5] [cs=7.2/90] [th=M4-6H] [thd=8]     diameter or hole callout
  r V1 1.0 x y [n=4]   c V1 3 x y [n=4] [ang=45]   ang V1 40.6 x y   pcd V1 50 x y [n=6]
  hang V1 45 cx cy hx hy              the angle from a centreline through (cx,cy) to the hole at (hx,hy)
  slot V1 5.4x3.4 x y [n=]            a slot callout, the two numbers as printed
  cl V1 v 476 | cl V1 h 300           a drawn centreline that runs through the part, not a hole's own cross
                                 `pair 904 1058`: it is the middle of that pair of edges only (a pocket or slot)
  eq V1 h 4 20                        "4 x 20": equal pitches stated once
  default R 0.5 | default C 0.5       a general note that sizes every unlabelled corner
  fcf .. | datum .. | rough .. | note ..   kept as text
  cap 2.5                             height of the dimension figures at full size, mm (only with a printed paper size)
  model3d                             the sheet sends the reader to the 3D model for missing sizes
  overlap ..                          text over text, line or part outline, as seen
  unreadable ..                       something printed that could not be read: never guessed

Options on any dimension: tol=+0.02/-0.01  ref (printed in brackets)  tc (to confirm)
         virt  it ends on a drawn construction line, not on the part: bound only to sharp corners, else unresolved
"""
import re
import shlex


def _num(s):
    s = s.replace(",", ".")
    v = float(s)
    return v, len(s.split(".")[1]) if "." in s else 0


def _tol(s):
    if s.startswith("+-"):
        t = float(s[2:])
        return [-t, t]
    a, b = s.split("/")
    a, b = float(a), float(b)
    return [min(a, b), max(a, b)]


def new_sheet(sid, unit):
    return {"id": sid, "unit": unit, "paper": None, "proj": None, "projsym": None, "views": {}, "dims": [],
            "centrelines": [], "equal": [], "defaults": [], "fcf": [], "datums": [], "rough": [], "notes": [],
            "model3d": False, "overlaps": None, "unreadable": [], "texts": None, "invented": None, "checks": None}


def add(sheet, kind, view, text, **k):
    d = {"i": len(sheet["dims"]), "kind": kind, "view": view, "text": text}
    m = re.match(r"^M(\d+(?:\.\d+)?)(?:[xX*](\d+(?:\.\d+)?))?", text)
    if m:
        d["thread"], d["value"], d["dec"] = text, float(m.group(1)), 0
        d["pitch"] = float(m.group(2)) if m.group(2) else None
    else:
        d["value"], d["dec"] = _num(text)
    d.update(k)
    sheet["dims"].append(d)
    return d


def parse_text(path):
    with open(path, encoding="utf-8") as f:
        lines = f.read().splitlines()
    s = new_sheet(None, "px")
    s["overlaps"] = []
    for no, line in enumerate(lines, 1):
        line = line.split(" #")[0].strip()
        if not line or line.startswith("#"):
            continue
        try:
            _statement(s, line)
        except (ValueError, IndexError, KeyError) as e:
            raise ValueError("%s line %d: %s (%s)" % (path, no, line, e))
    return s


def _statement(s, line):
    key, _, rest = line.partition(" ")
    if key in ("fcf", "datum", "rough", "note", "overlap", "unreadable"):
        s[{"rough": "rough", "datum": "datums", "note": "notes", "overlap": "overlaps"}.get(key, key)].append(rest)
        return
    t = shlex.split(rest)
    if key in ("id", "paper", "proj", "projsym"):
        s[key] = t[0]
    elif key == "cap":              # capital height of the dimension text at 1:1, measured on the image, +-0.2 mm
        s["texts"] = [dict(cls="dimension", cap=float(t[0]), s="")]
    elif key == "model3d":
        s["model3d"] = True
    elif key == "default":
        s["defaults"].append([t[0], float(t[1])])
    elif key == "view":
        name, kind = t[0], t[1]
        if kind == "detail":
            k, cx, cy, px, py = map(float, t[2:7])
            s["views"][name] = {"kind": kind, "k": k, "c": [cx, cy], "pc": [px, py], "parent": t[7]}
        elif kind in ("ortho", "section"):
            s["views"][name] = {"kind": kind, "box": [float(x) for x in t[2:6]], "r": t[6], "u": t[7],
                                "partial": "partial" in t[8:]}
        else:
            s["views"][name] = {"kind": kind}
    elif key == "broken":
        s["views"][t[0]].setdefault("knots", {})[t[1]] = [[float(q) for q in x.split(":")] for x in t[2:]]
    elif key == "cl":
        s["centrelines"].append({"view": t[0], "dir": t[1], "at": float(t[2])})
        if "pair" in t:
            s["centrelines"][-1]["pair"] = [float(x) for x in t[t.index("pair") + 1:][:2]]
    elif key == "eq":
        s["equal"].append({"view": t[0], "dir": t[1], "n": int(t[2]), "pitch": float(t[3])})
    elif key in ("oh", "ov"):
        base = None
        for item in t[1:]:
            v, p, *tol = item.split("@")        # 3@583@+0/-0.01 carries its own tolerance
            p = float(p)
            if base is None:
                if _num(v)[0] != 0:
                    raise ValueError("the first ordinate must be 0")
                base = p
            else:
                add(s, "linear", t[0], v, dir=key[1], p=[base, p], ordinate=True,
                    **({"tol": _tol(tol[0])} if tol else {}))
    else:
        opts, pos = {}, []
        for x in t:
            if x in ("thru", "ref", "tc", "virt"):
                opts[x] = True
            elif re.match(r"^(n|depth|cb|cs|th|thd|tol|ang)=", x):
                k, v = x.split("=", 1)
                if k == "n":
                    opts["n"] = int(v)
                elif k in ("depth", "thd", "ang"):
                    opts[k] = float(v)
                elif k in ("cb", "cs"):
                    opts[k] = [float(q) if q else None for q in (v + "/").split("/")[:2]]
                elif k == "tol":
                    opts["tol"] = _tol(v)
                else:
                    opts[k] = v
            else:
                pos.append(x)
        view, text = pos[0], pos[1]
        if view not in s["views"]:
            raise ValueError("unknown view " + view)
        q = [float(x) for x in pos[2:]]
        need = {"h": 2, "v": 2, "hd": 2, "vd": 2, "a": 4, "d": 2, "r": 2, "c": 2, "ang": 2, "pcd": 2, "slot": 2, "hang": 4}[key]
        if len(q) != need:
            raise ValueError("%s needs %d coordinates" % (key, need))
        if key in ("h", "v", "hd", "vd"):
            add(s, "linear", view, text, dir=key[0], p=q, round=len(key) == 2, **opts)
        elif key == "slot":
            a, b = re.split("[xX]", text)
            d = add(s, "slot", view, a, p=q, **opts)
            d["width"] = float(b)
        else:
            k = {"a": "aligned", "d": "dia", "r": "rad", "c": "chamfer", "ang": "angle", "pcd": "pcd", "hang": "hang"}[key]
            add(s, k, view, text, p=q, **opts)
