"""Tie every printed dimension to what it touches on the part, by WHERE it is drawn, then compare the number.

A dimension is bound by its anchors only. Its value never chooses a feature somewhere else on the part, so a wrong
number stays bound to the right feature and is reported as wrong. When the anchors leave more than one candidate
within reach (a hand-read pixel is good to a few pixels), a candidate that agrees with the number is preferred.

Status of a dimension:
  confirmed     the STEP has this value there
  rounded       the STEP value is off by more than 0.05 but within half the last printed digit
  contradicted  something is there and its value is different
  unresolved    nothing readable there, or a kind the reader cannot measure: never a pass
"""
import itertools
import math
from model import OTHER, AX

SHEET = {"X": 0, "Y": 1, "Z": 2}
# coarse pitch by nominal thread size (ISO 261)
COARSE = {1: .25, 1.2: .25, 1.4: .3, 1.6: .35, 2: .4, 2.5: .45, 3: .5, 4: .7, 5: .8, 6: 1, 8: 1.25, 10: 1.5, 12: 1.75,
          14: 2, 16: 2, 18: 2.5, 20: 2.5, 22: 2.5, 24: 3, 27: 3, 30: 3.5, 36: 4}


def rotations():
    for p in itertools.permutations(range(3)):
        for s in itertools.product((1, -1), repeat=3):
            m = [[0] * 3 for _ in range(3)]
            for i in range(3):
                m[p[i]][i] = s[i]           # sheet axis i points along +/- model axis p[i]
            d = (m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1]) - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0])
                 + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]))
            if d == 1:
                yield [(p[i], s[i]) for i in range(3)]


def _vec(tok):
    return SHEET[tok[1]], (1 if tok[0] == "+" else -1)


class View:
    """Maps a place on the sheet to coordinates of the part along the view's two axes."""

    def __init__(self, name, v, rot, bbox, flip=False):
        self.name, self.kind = name, v["kind"]
        self.ax = {}
        deep = SHEET[v.get("deep", "Z")]
        for d, tok in (("h", v["r"]), ("v", v["u"])):
            i, s = _vec(tok)
            if flip and i == deep:             # depth direction: first or third angle, whichever the sheet used
                s = -s
            m, ms = rot[i]
            self.ax[d] = (m, s * ms)
        (a, sa), (b, sb) = self.ax["h"], self.ax["v"]
        self.w = 3 - a - b
        # the viewer looks from the side right x up points to
        self.toward = (1 if (b - a) % 3 == 1 else -1) * sa * sb
        x0, y0, x1, y1 = v["box"]
        lo, hi = bbox
        self.map, self.scale = {}, {}
        for d, (p0, p1) in (("h", (x0, x1)), ("v", (y1, y0))):      # sheets grow downwards
            m, s = self.ax[d]
            c0, c1 = (lo[m], hi[m]) if s > 0 else (hi[m], lo[m])
            self.map[d] = (p0, c0, (c1 - c0) / (p1 - p0) if p1 != p0 else 0.0)
            self.scale[d] = abs((c1 - c0) / (p1 - p0)) if p1 != p0 else 0.0
        self.knots = {}
        for d, ks in v.get("knots", {}).items():
            m, s = self.ax[d]
            up = d == "v" and ks[0][0] > ks[-1][0]
            at0 = lo[m] if (s > 0) == (d == "h" or up) else hi[m]
            sg = 1 if at0 == lo[m] else -1
            self.knots[d] = sorted((p, at0 + sg * q) for p, q in ks)
            self.scale[d] = self.scale["v" if d == "h" else "h"]

    def at(self, d, p):
        if d in self.knots:
            ks = self.knots[d]
            for (p0, c0), (p1, c1) in zip(ks, ks[1:]):
                if p <= p1 or (p1, c1) == ks[-1]:
                    return c0 + (p - p0) * (c1 - c0) / (p1 - p0)
        p0, c0, k = self.map[d]
        return c0 + (p - p0) * k

    def point(self, x, y):
        """-> (a, b) in the order OTHER[w] uses."""
        c = {self.ax["h"][0]: self.at("h", x), self.ax["v"][0]: self.at("v", y)}
        a, b = OTHER[self.w]
        return c[a], c[b]


class Detail(View):
    def __init__(self, name, v, parent):
        self.__dict__.update(parent.__dict__)
        self.name, self.kind = name, "detail"
        self.map = {}
        for d, j in (("h", 0), ("v", 1)):
            p0, c0, k = parent.map[d]
            self.map[d] = (v["c"][j], c0 + (v["pc"][j] - p0) * k, k / v["k"])
        self.scale = {d: s / v["k"] for d, s in parent.scale.items()}


def make_views(sheet, rot, bbox, flips):
    out = {}
    for n, v in sheet["views"].items():
        if v["kind"] in ("ortho", "section"):
            out[n] = View(n, v, rot, bbox, flips.get(n, False))
    for n, v in sheet["views"].items():
        if v["kind"] == "detail" and v["parent"] in out:
            out[n] = Detail(n, v, out[v["parent"]])
    return out


def tolerance(d, angle=False):
    """(tight, loose): agreement, and agreement only because the print is rounded."""
    half = 0.5 * 10 ** (-d["dec"]) * 1.0001
    return (min(half, 0.5) if angle else min(half, 0.05)), half


def judge(d, true, angle=False):
    tight, loose = tolerance(d, angle)
    e = true - d["value"]
    if abs(e) <= tight + 1e-6:
        return "confirmed"
    if d.get("tol") and d["tol"][0] - 1e-6 <= e <= d["tol"][1] + 1e-6:
        return "confirmed"
    # A print may round, but not past what ISO 2768-1 medium allows a shop on that size.
    v = abs(d["value"])
    coarse = 0.5 if angle else next(q for lim, q in ((6, .1), (30, .2), (120, .3), (400, .5), (1000, .8), (1e9, 1.2))
                                    if v <= lim)
    return "rounded" if abs(e) <= min(loose, coarse) else None


class Binder:
    def __init__(self, model, sheet, views, reach):
        self.m, self.s, self.v, self.reach = model, sheet, views, reach
        self.t = model.t
        self.anchor_cache = {}

    # ── what a linear dimension can start or end on ──────────────────────
    def anchors(self, axis, view):
        key = (axis, view.w)
        if key in self.anchor_cache:
            return self.anchor_cache[key]
        m, out = self.m, []

        def add(at, fn, rank, what, pt=None):
            out.append((at, fn, rank, what, pt))
        for k, v in list(m.x.items()):
            if k[0] == "S" and k[1] == axis:
                add(v, (lambda x, k=k: x[k]), 0, "station")
            elif k[0] == "Z" and k[1] == axis:
                add(v, (lambda x, k=k: x[k]), 1, "cone end")
        for c in self.t["cyls"]:
            if c["w"] == axis:
                continue
            j = OTHER[c["w"]].index(axis)
            cv, r = c["vars"][j], c["vars"][2]
            for s in (1, -1):
                add(m.x[cv] + s * m.x[r], (lambda x, cv=cv, r=r, s=s: x[cv] + s * x[r]), 1, "side of R%.4g" % m.x[r])
        for h in self.t["holes"]:
            if h["w"] == axis:
                continue
            j = OTHER[h["w"]].index(axis)
            for st in h["steps"]:
                if "big" in st:
                    cv, r = h["vars"]["loc"][j], st["big"]
                    for s in (1, -1):
                        add(m.x[cv] + s * m.x[r], (lambda x, cv=cv, r=r, s=s: x[cv] + s * x[r]), 1, "countersink edge")
        for rank, pts in ((1, self.t["corners"]), (2, self.t["sharps"])):
            for c in pts:
                if axis == c["w"]:
                    continue
                j = OTHER[c["w"]].index(axis)
                fn = m.meet(c["f"][0], c["f"][1], c["w"], c["p"])
                if fn:
                    add(c["p"][j], (lambda x, fn=fn, j=j: fn(x)[j]), rank + (0 if c["w"] == view.w else 1),
                        "corner" if rank == 1 else "sharp corner")
        for c in self.t["cyls"]:                # where a round face runs into a rolled edge: a value, not a constraint
            if c["w"] == axis:
                for z in c["z"]:
                    add(z, (lambda x, z=z: z), 3, "edge of a round face")
        for k in self.t["cones"]:               # where a taper would meet a plain diameter, the corner being rolled
            if k["w"] != axis or "vars" not in k:
                continue
            (z0, r0), (z1, r1) = k["vars"]["ends"]
            if abs(m.x[r1] - m.x[r0]) < 1e-6:
                continue
            for c in self.t["cyls"]:
                if c["w"] == axis and math.dist(c["c"], k["c"]) < 1e-3:
                    fn = (lambda x, q=k["vars"], R=c["vars"][2]:
                          (x[R] - x[q["place"]]) / (q["sgn"] * math.tan(x[q["ang"]])))
                    add(fn(m.x), fn, 2, "taper corner")
        best = {}
        for a in out:
            k = round(a[0], 3)
            if k not in best or a[2] < best[k][2]:
                best[k] = a
        self.anchor_cache[key] = sorted(best.values(), key=lambda a: a[0])
        return self.anchor_cache[key]

    def bind(self, d):
        """-> dict(status, true, what, row, feats)"""
        v = self.v.get(d["view"])
        if v is None:
            return dict(status="unresolved", why="the view cannot be mapped to the part")
        try:
            return getattr(self, "_" + d["kind"])(d, v)
        except (KeyError, AttributeError):
            if hasattr(self, "_" + d["kind"]):
                raise
            return dict(status="unresolved", why="no reader for a %s dimension" % d["kind"])

    def _linear(self, d, v):
        ax, _ = v.ax[d["dir"]]
        k = v.scale[d["dir"]]
        tol = max(self.reach * k, 0.02)
        p, q = (v.at(d["dir"], x) for x in d["p"])
        if d.get("round"):
            r = self._across(d, v, ax, p, q, tol)
            h = self.hole_of(r["feat"]) if "feat" in r else None
            if h:
                r["hole"], r["rows"], r["claims"] = h["id"], [r["row"]], []
                self._hole_claims(d, h, r)
            return r
        A = [a for a in self.anchors(ax, v) if abs(a[0] - p) <= tol]
        B = [a for a in self.anchors(ax, v) if abs(a[0] - q) <= tol]
        pairs = [(a, b) for a in A for b in B if abs(a[0] - b[0]) > 1e-6]
        if d.get("virt") and not any(judge(d, abs(a[0] - b[0])) for a, b in pairs):
            return dict(status="unresolved", why="ends on a construction line")
        if not pairs:
            return dict(status="unresolved", why="nothing on the part at one end of it")

        def cost(ab):
            return abs(ab[0][0] - p) + abs(ab[1][0] - q) + tol * .3 * (ab[0][2] + ab[1][2])
        good = [(judge(d, abs(a[0] - b[0])), a, b) for a, b in pairs]
        for want in ("confirmed", "rounded"):
            g = [(a, b) for s, a, b in good if s == want]
            if g:
                a, b = min(g, key=cost)
                break
        else:
            want = "contradicted"
            a, b = min(pairs, key=cost)
        s = 1 if b[0] > a[0] else -1
        more = {}
        if d.get("depth"):          # "48 deep 2": the floor below the face the reader looks at
            top = self.t["bbox"][1 if v.toward > 0 else 0][v.w]
            fl = top - v.toward * d["depth"]
            ks = [next((k for k, x in self.m.x.items() if k[0] == "S" and k[1] == v.w and abs(x - q) < 0.05), None)
                  for q in (top, fl)]
            if all(ks):
                more["rows"] = [self.m.grad(lambda x: s * (b[1](x) - a[1](x))), {ks[0]: 1.0, ks[1]: -1.0}]
        return dict(**more, status=want, true=abs(a[0] - b[0]), what="%s %.3f to %s %.3f along %s" % (
            a[3], a[0], b[3], b[0], AX[ax]), row=self.m.grad(lambda x: s * (b[1](x) - a[1](x))), ends=(ax, a[0], b[0]))

    def _across(self, d, v, ax, p, q, tol):
        """A diameter printed across the side of a round feature."""
        c0 = (p + q) / 2
        cand = []
        for c in self.t["cyls"]:
            if c["w"] == ax:
                continue
            j = OTHER[c["w"]].index(ax)
            cand.append((abs(c["c"][j] - c0) + abs(abs(p - q) - 2 * c["r"]) / 2, 2 * c["r"], c["vars"][2], c["id"]))
        for h in self.t["holes"]:
            if h["w"] != ax:
                j = OTHER[h["w"]].index(ax)
                for st in h["steps"]:
                    if "big" in st:
                        r = self.m.x[st["big"]]
                        cand.append((abs(h["c"][j] - c0) + abs(abs(p - q) - 2 * r) / 2, 2 * r, st["big"], h["id"]))
        for k in self.t["cones"]:
            if k["w"] != ax and "vars" in k:
                j = OTHER[k["w"]].index(ax)
                for zk, rk in k["vars"]["ends"]:
                    r = self.m.x[rk]
                    cand.append((abs(k["c"][j] - c0) + abs(abs(p - q) - 2 * r) / 2, 2 * r, rk, k["id"]))
        return self._pick(d, [c for c in cand if c[0] <= 1.5 * tol], "diameter")

    def _pick(self, d, cand, what, angle=False):
        """cand: (distance, true value, radius unknown, feature id)"""
        if not cand:
            return dict(status="unresolved", why="no round feature there")
        cand.sort(key=lambda c: c[0])
        if d.get("thread"):
            ok = [c for c in cand if self._thread_ok(d, c[1])]
            st = "confirmed" if ok else "contradicted"
        else:
            st = "contradicted"
            for want in ("confirmed", "rounded"):
                ok = [c for c in cand if judge(d, c[1], angle) == want]
                if ok:
                    st = want
                    break
        c = ok[0] if ok else cand[0]
        near = [x for x in cand if abs(x[1] - c[1]) < 1e-3]
        return dict(status=st, true=c[1], what="%s of feature %s" % (what, c[3]), row={c[2]: 2.0}, feat=c[3],
                    near=[x[3] for x in near], var=c[2])

    @staticmethod
    def _thread_ok(d, dia):
        n = d["value"]
        p = d.get("pitch") or COARSE.get(n, 0.15 * n)
        return n - 1.3 * p - 0.05 <= dia <= n + 0.05

    def _round_near(self, d, v, kinds):
        """Round features seen end-on whose centre or rim is at the place, then those seen from the side."""
        x, y = v.point(*d["p"])
        tol = max(self.reach * max(v.scale.values()), 0.02)
        a, b = OTHER[v.w]
        out = []

        def near(c, r):
            g = math.dist(c, (x, y))
            return min(g, abs(g - r)) if g <= r + tol else 1e9
        for c in self.t["cyls"]:
            if ("full" if c["full"] else "arc") not in kinds:
                continue
            if c["w"] == v.w:
                e = near(c["c"], c["r"])
                if not c["full"] and e < 1e9 and not self._on_arc(c, (x, y), tol):
                    e += tol
                out.append((e, 2 * c["r"], c["vars"][2], c["id"], c))
            elif "full" in kinds and c["full"]:
                j = OTHER[c["w"]].index(a if c["w"] == b else b)
                along, across = (x, y) if c["w"] == a else (y, x)
                e = abs(abs(across - c["c"][j]) - c["r"])
                if c["z"][0] - tol <= along <= c["z"][1] + tol and abs(across - c["c"][j]) <= c["r"] + tol:
                    out.append((min(e, tol * .9), 2 * c["r"], c["vars"][2], c["id"], c))
        if "full" in kinds:
            for h in self.t["holes"]:
                for st in h["steps"]:
                    if "big" in st and h["w"] == v.w:
                        r = self.m.x[st["big"]]
                        out.append((near(h["c"], r), 2 * r, st["big"], h["id"], h))
        out = [c for c in out if c[0] <= tol]
        for k in self.t["cones"]:           # the rings where a taper ends
            if "vars" in k and k["w"] == v.w:
                for _, rk in k["vars"]["ends"]:
                    e = near(k["c"], self.m.x[rk])
                    if e <= tol:
                        out.append((e, 2 * self.m.x[rk], rk, "cone%d" % k["id"], k))
        if "full" in kinds:                 # a leader to any ring of a stepped hole speaks for the whole stack
            for h in self.t["holes"]:
                ids = {st.get("cyl") for st in h["steps"]} | {h["id"]}
                hit = [c[0] for c in out if c[3] in ids]
                if hit and h["w"] == v.w:
                    for c in self.t["cyls"]:
                        if c["id"] in ids and all(q[3] != c["id"] for q in out):
                            out.append((min(hit) + tol * .01, 2 * c["r"], c["vars"][2], c["id"], c))
        return out, tol

    def _on_arc(self, c, p, tol):
        cs = [q["p"] for q in self.t["corners"] if q["w"] == c["w"] and c["id"] in q["f"]]
        return any(math.dist(q, p) <= max(2 * c["r"], tol) for q in cs)

    def _dia(self, d, v):
        cand, tol = self._round_near(d, v, ("full", "arc"))
        if d.get("cb") or d.get("cs") or d.get("depth") or d.get("thru"):
            full = [c for c in cand if c[4].get("full") or "steps" in c[4]]
            cand = full or cand
        r = self._pick(d, [c[:4] for c in cand], "diameter")
        if "var" not in r:
            return r
        h = self.hole_of(r["feat"])
        r["hole"] = h["id"] if h else None
        r["rows"], r["claims"] = [], []
        if h:
            self._hole_claims(d, h, r)
            for g in self.like(h):          # the same callout speaks for every hole like this one
                q = dict(true=r["true"], rows=[], claims=[])
                self._hole_claims(d, g, q)
                r["rows"] += q["rows"]
            n = len(self.like(h)) + 1
            arcs = [c for c in self.t["cyls"] if not c["full"] and c["concave"] and c["w"] == h["w"]
                    and abs(2 * c["r"] - r["true"]) < 2e-3]
            if arcs and d.get("n", 1) > n:
                r["rows"].append({arcs[0]["vars"][2]: 2.0})
                r["extra"] = len(arcs)
        return r

    def like(self, h):
        def shape(g):
            return [(round(s.get("r", -1), 3), round(s["z"][1] - s["z"][0], 2)) for s in g["steps"]]
        a = shape(h)
        return [g for g in self.t["holes"] if g is not h and g["thru"] == h["thru"]
                and (shape(g) == a or shape(g)[::-1] == a)]

    def hole_of(self, fid):
        for h in self.t["holes"]:
            if h["id"] == fid or any(s.get("cyl") == fid or s.get("cone") == fid for s in h["steps"]):
                return h
        return None

    def _hole_claims(self, d, h, r):
        """The rest of a hole callout: counterbore, countersink, depth. Each is its own printed value."""
        m, w = self.m, h["w"]
        cyl = [s for s in h["steps"] if "cyl" in s]
        mouth = h["z"][1] if h["open"] == [1] else h["z"][0] if h["open"] == [-1] else None
        me = next((s for s in cyl if abs(2 * s["r"] - r["true"]) < 1e-3), cyl[0])

        def claim(name, val, true, rows, dec=2):
            ok = true is not None and abs(true - val) <= 0.05 + 1e-6
            r["claims"].append(dict(name=name, printed=val, true=true, status="confirmed" if ok else "contradicted"))
            r["rows"] += rows
        if d.get("cb"):
            dia, dep = d["cb"]
            big = [s for s in cyl if s["r"] > me["r"] + 1e-3]
            c = min(big, key=lambda s: abs(2 * s["r"] - dia), default=None)
            claim("counterbore diameter", dia, 2 * c["r"] if c else None, [{m.size("bore", c["r"]): 2.0}] if c else [])
            if dep is not None and c:
                z0, z1 = c["z"]
                if mouth is not None and abs(abs(mouth - (z0 if h["open"] == [1] else z1)) - (z1 - z0)) < 0.05:
                    z0, z1 = (z0, mouth) if h["open"] == [1] else (mouth, z1)       # past a broken edge
                rows = [m.grad(lambda x, a=m.st(w, z0), b=m.st(w, z1): x[b] - x[a])]
                claim("counterbore depth", dep, z1 - z0, rows)
        if d.get("cs"):
            dia, ang = d["cs"]
            c = next((s for s in h["steps"] if s.get("role") in ("countersink", "mouth chamfer")), None)
            claim("countersink diameter", dia, 2 * m.x[c["big"]] if c else None, [{c["big"]: 2.0}] if c else [])
            if ang is not None:
                claim("countersink angle", ang, 2 * c["half_deg"] if c else None, [{c["ang"]: 2.0}] if c else [])
        if d.get("depth"):
            if h["thru"]:
                # A modelling program prints the drill setting even where it breaks out: say so, do not call it a size.
                lo, hi = min(q["z"][0] for q in cyl), max(q["z"][1] for q in cyl)
                spans = [(me["z"][0], me["z"][1]), (lo, hi), (lo, me["z"][1]), (me["z"][0], hi)]
                z0, z1 = min(spans, key=lambda q: abs(q[1] - q[0] - d["depth"]))
                ok = abs(z1 - z0 - d["depth"]) < .05
                r["claims"].append(dict(name="depth on a through hole", printed=d["depth"], true=z1 - z0,
                                        status="confirmed" if ok else "through"))
                if ok:
                    r["rows"].append(m.grad(lambda x, a=m.st(w, z0), b=m.st(w, z1): x[b] - x[a]))
            else:
                bz = h["blind_z"]
                own = me["z"][1] - me["z"][0]
                whole = abs(mouth - bz) if mouth is not None else own
                tip = h["z"][1] - h["z"][0]
                val = d["depth"]
                s = 1 if h["open"] == [1] else -1
                far = me["z"][0] if s == 1 else me["z"][1]          # where this diameter ends, from the mouth
                cum = abs(mouth - far) if mouth is not None else own
                near = min((own, whole, tip, cum), key=lambda q: abs(q - val))
                top = m.st(w, me["z"][1] if s == 1 else me["z"][0]) if near is own else m.st(
                    w, mouth if mouth is not None else bz)
                end = bz if near is whole or near is tip else far
                known = any(k[0] == "S" and k[1] == w and abs(m.x[k] - end) < 1e-3 for k in m.x)
                claim("depth", val, near, [m.grad(lambda x, a=m.st(w, end), b=top: s * (x[b] - x[a]))] if known else [])
        if d.get("thd") and not d.get("depth") and not h["thru"] and mouth is not None:
            # ISO 6410-1: the drill depth may be left out, it is then 1.25 x the thread length
            s = 1 if h["open"] == [1] else -1
            r["rows"].append(m.grad(lambda x, a=m.st(w, h["blind_z"]), b=m.st(w, mouth): s * (x[b] - x[a])))
        if d.get("thru") and not h["thru"]:
            r["claims"].append(dict(name="through", printed="thru", true="blind", status="contradicted"))

    def _rad(self, d, v):
        cand, tol = self._round_near(d, v, ("arc", "full"))
        r = None
        if cand:
            r = self._pick(d, [(c[0], c[1] / 2, c[2], c[3]) for c in cand], "radius")
            if "row" in r:
                r["row"] = {r["var"]: 1.0}
            if r["status"] in ("confirmed", "rounded"):
                return r
        bl = [b for b in self.t["blends"] if judge(d, b["r"])]
        same = bl or [c for c in self.t["cyls"] if not c["full"] and judge(d, c["r"])]
        if same:
            k = self.m.size("arc", same[0]["r"])
            return dict(status="confirmed", true=same[0]["r"], what="a rolled edge of that size (its place not checked)",
                        row={k: 1.0}, var=k, feat="arc R%.4g" % same[0]["r"], loose=True)
        return r or dict(status="unresolved", why="no arc there")

    def _legs(self):
        """Every chamfer as (leg1, leg2, rows, id, place(w, p) or None)."""
        out, m = [], self.m
        for p in self.t["inclined"]:
            ends = [c for c in self.t["corners"] + self.t["sharps"] if p["id"] in c["f"] and c["w"] == p["w"]
                    and not c.get("tangent")]
            if len(ends) < 2:
                continue
            e = max(itertools.combinations(ends, 2), key=lambda q: math.dist(q[0]["p"], q[1]["p"]))
            f = [m.meet(q["f"][0], q["f"][1], p["w"], q["p"]) for q in e]
            if not all(f):
                continue
            rows = []
            for j in (0, 1):
                s = 1 if e[0]["p"][j] > e[1]["p"][j] else -1
                rows.append(m.grad(lambda x, j=j, s=s, f=f: s * (f[0](x)[j] - f[1](x)[j])))
            legs = [abs(e[0]["p"][j] - e[1]["p"][j]) for j in (0, 1)]
            mid = [(e[0]["p"][j] + e[1]["p"][j]) / 2 for j in (0, 1)]
            out.append((legs, rows, "slant%d" % p["id"], (p["w"], mid)))
        for h in self.t["holes"]:
            for q in h["steps"]:
                if q.get("base"):
                    out.append(([abs(m.x[q["big"]] - m.x[q["base"]]), abs(q["z"][1] - q["z"][0])],
                                [{q["big"]: 1.0, q["base"]: -1.0}, {q["ang"]: 1.0}], "mouth of " + h["id"], None))
        for k in self.t["cones"]:
            if "vars" in k:
                (z0, r0), (z1, r1) = k["vars"]["ends"]
                sr = 1 if m.x[r1] > m.x[r0] else -1
                rows = [m.grad(lambda x, a=z0, b=z1: x[b] - x[a]),
                        m.grad(lambda x, a=r0, b=r1, s=sr: s * (x[b] - x[a]))]
                out.append(([abs(m.x[z1] - m.x[z0]), abs(m.x[r1] - m.x[r0])], rows, "cone%d" % k["id"], None))
        return out

    def _chamfer(self, d, v):
        legs = self._legs()
        x, y = v.point(*d["p"])
        tol = max(self.reach * max(v.scale.values()), 0.02)

        def fits(q):
            return any(judge(d, l) for l in q[0])
        here = [q for q in legs if q[3] and q[3][0] == v.w and math.dist(q[3][1], (x, y)) <= tol + max(q[0])]
        here.sort(key=lambda q: math.dist(q[3][1], (x, y)))
        good = [q for q in here if fits(q)] or [q for q in legs if fits(q)]
        if good:
            rows = [r for q in legs if fits(q) for r in q[1]]
            return dict(status="confirmed", true=min(good[0][0], key=lambda l: abs(l - d["value"])),
                        what="chamfer " + good[0][2], row=good[0][1][0], rows=rows, feat=good[0][2],
                        alike=sum(1 for q in legs if fits(q)))
        if here:
            return dict(status="contradicted", true=here[0][0][0], what="chamfer " + here[0][2], row=here[0][1][0],
                        rows=[r for r in here[0][1]], feat=here[0][2])
        if legs and not self.t["unread"]:       # seen from the side, or misplaced: no chamfer on the part has this size
            q = min(legs, key=lambda q: min(abs(l - d["value"]) for l in q[0]))
            return dict(status="contradicted", true=min(q[0], key=lambda l: abs(l - d["value"])), row=q[1][0],
                        rows=[], what="no chamfer of that size on the part; nearest " + q[2], feat=q[2])
        return dict(status="unresolved", why="no chamfer there")

    def _angle(self, d, v):
        m = self.m
        pts = [v.point(*q) for q in (d["p"], d.get("p2")) if q]

        def off(p):
            t = m.x[p["vars"][0]]
            return min(abs(math.cos(t) * x + math.sin(t) * y - p["d"]) for x, y in pts)
        cand = []
        for p in self.t["inclined"]:
            if p["w"] != v.w:
                continue
            th = m.x[p["vars"][0]]
            g = off(p)
            for q in self.t["inclined"]:
                if q["w"] == v.w and q["vars"][0] != p["vars"][0]:
                    g2 = off(q)
                    a = math.degrees(abs(th - m.x[q["vars"][0]])) % 180
                    for val in (a, 180 - a, 180 + a, 360 - a):
                        cand.append((min(g, g2), val, m.grad(lambda X, i=p["vars"][0], j=q["vars"][0]: X[i] - X[j]),
                                     p["id"]))
            a = math.degrees(th) % 90
            for val in (a, 90 - a, 90 + a, 180 - a):
                cand.append((g, val, {p["vars"][0]: 1.0}, p["id"]))
        for k in self.t["cones"]:
            role = next((s for h in self.t["holes"] for s in h["steps"] if s.get("cone") == k["id"]), {})
            if role.get("role") == "drill point":
                for val in (k["half_deg"], 2 * k["half_deg"]):      # a true value, and nothing a maker needs
                    cand.append((0.0 if k["w"] != v.w else 1e6, val, {}, "drill point of cone%d" % k["id"]))
                continue
            key = ("A", round(k["half_deg"], 3))
            if key in m.x:
                for val in (k["half_deg"], 2 * k["half_deg"], 90 - k["half_deg"], 180 - k["half_deg"],
                            360 - 2 * k["half_deg"]):
                    cand.append((0.0 if k["w"] != v.w else 1e6, val, {key: 1.0}, "cone%d" % k["id"]))
        if not cand:
            return dict(status="unresolved", why="no slanted face in this view")
        cand.sort(key=lambda c: c[0])
        tol = 3 * max(self.reach * max(v.scale.values()), 0.02)
        for want in ("confirmed", "rounded"):
            ok = [c for c in cand if c[0] <= tol and judge(d, c[1], True) == want]
            if ok:
                out = dict(status=want, true=ok[0][1], what="angle of slanted face %s" % ok[0][3], row=ok[0][2],
                           feat=ok[0][3])
                if d.get("n") and any(p["id"] == ok[0][3] for p in self.t["inclined"]):
                    # "4x 8 deg" speaks for every face of this view that leans as much; views count their own
                    def lean(p):
                        a = math.degrees(m.x[p["vars"][0]]) % 90
                        return min(a, 90 - a)
                    said = min(ok[0][1] % 90, 90 - ok[0][1] % 90)
                    like = [p for p in self.t["inclined"] if abs(lean(p) - said) < 1e-3]
                    out.update(rows=[{p["vars"][0]: 1.0} for p in like if p["w"] == v.w], alike=len(like))
                return out
        here = [c for c in cand if c[0] <= tol and c[0] < 1e5]
        if here:
            c = min(here, key=lambda c: abs(c[1] - d["value"]))
            return dict(status="contradicted", true=c[1], what="angle of slanted face %s" % c[3], row=c[2], feat=c[3])
        return dict(status="unresolved", why="no slanted face there")

    def _points(self, v):
        m, out = self.m, []
        for c in self.t["cyls"]:
            if c["w"] == v.w:
                out.append((c["c"], lambda x, k=c["vars"]: (x[k[0]], x[k[1]])))
        for c in self.t["corners"] + self.t["sharps"]:
            if c["w"] == v.w:
                f = m.meet(c["f"][0], c["f"][1], c["w"], c["p"])
                if f:
                    out.append((c["p"], f))
        return out

    def _aligned(self, d, v):
        m = self.m
        P, R = v.point(*d["p"][:2]), v.point(*d["p"][2:])
        tol = max(self.reach * max(v.scale.values()), 0.02) * 1.5
        pts = self._points(v)
        A = [q for q in pts if math.dist(q[0], P) <= tol]
        B = [q for q in pts if math.dist(q[0], R) <= tol]
        rim = []                    # a wall between two circles of one centre
        for c, q in itertools.permutations([c for c in self.t["cyls"] if c["w"] == v.w], 2):
            if math.dist(c["c"], q["c"]) < 1e-3 and abs(c["r"] - q["r"]) > 1e-3:
                e = abs(math.dist(c["c"], P) - c["r"]) + abs(math.dist(q["c"], R) - q["r"])
                if e <= tol:
                    rim.append((e, abs(c["r"] - q["r"]), c["vars"][2], q["vars"][2]))
        for e, val, a, b in sorted(rim):
            if judge(d, val):
                s = 1 if m.x[a] > m.x[b] else -1
                return dict(status=judge(d, val), true=val, what="wall between two circles",
                            row={a: 1.0 * s, b: -1.0 * s})
        cand = [(math.dist(a[0], P) + math.dist(b[0], R), math.dist(a[0], b[0]), a[1], b[1]) for a in A for b in B
                if math.dist(a[0], b[0]) > 1e-6]
        res = None
        for want in ("confirmed", "rounded"):
            ok = sorted((c for c in cand if judge(d, c[1]) == want), key=lambda c: c[0])
            if ok:
                f, g = ok[0][2:]
                return dict(status=want, true=ok[0][1], what="point to point",
                            row=m.grad(lambda x: math.dist(f(x), g(x))))
        if cand:
            c = min(cand, key=lambda c: c[0])
            res = dict(status="contradicted", true=c[1], what="point to point",
                       row=m.grad(lambda x: math.dist(c[2](x), c[3](x))))
        # square distance between slanted parallel faces, or a point and a slanted face
        L = math.dist(P, R)
        if L > 0:
            n = ((R[0] - P[0]) / L, (R[1] - P[1]) / L)
            ends = []
            for E in (P, R):
                got = []
                for p in self.t["inclined"]:
                    if p["w"] == v.w and abs(abs(p["n"][0] * n[0] + p["n"][1] * n[1]) - 1) < 0.02:
                        s = 1 if p["n"][0] * n[0] + p["n"][1] * n[1] > 0 else -1
                        e = abs(p["n"][0] * E[0] + p["n"][1] * E[1] - p["d"])
                        if e <= tol:
                            got.append((e, s * p["d"], (lambda x, k=p["vars"][1], s=s: s * x[k]), p["vars"][0]))
                ends.append(got)
            th = next((g[3] for e in ends for g in e), None)
            if th:
                s0 = 1 if math.cos(m.x[th]) * n[0] + math.sin(m.x[th]) * n[1] > 0 else -1
                for e, E in zip(ends, (P, R)):
                    for c, f in pts:
                        if math.dist(c, E) <= tol:
                            e.append((math.dist(c, E), s0 * (math.cos(m.x[th]) * c[0] + math.sin(m.x[th]) * c[1]),
                                      lambda x, f=f: s0 * (math.cos(x[th]) * f(x)[0] + math.sin(x[th]) * f(x)[1]), th))
                pair = [(a[0] + b[0], abs(b[1] - a[1]), a[2], b[2]) for a in ends[0] for b in ends[1]
                        if abs(a[1] - b[1]) > 1e-6]
                for c in sorted(pair, key=lambda c: c[0]):
                    if judge(d, c[1]):
                        return dict(status=judge(d, c[1]), true=c[1], what="square to a slanted face",
                                    row=m.grad(lambda x: c[3](x) - c[2](x)))
                if pair and not res:
                    c = min(pair, key=lambda c: c[0])
                    res = dict(status="contradicted", true=c[1], what="square to a slanted face",
                               row=m.grad(lambda x: c[3](x) - c[2](x)))
        return res or dict(status="unresolved", why="nothing on the part at one end of it")

    def _pcd(self, d, v):
        x, y = v.point(*d["p"])
        tol = max(self.reach * max(v.scale.values()), 0.02)
        hs = [h for h in self.t["holes"] if h["w"] == v.w]
        cen = {tuple(round(q, 3) for q in c["c"]) for c in self.t["cyls"] if c["w"] == v.w}
        rings = {}
        for c in cen:
            for h in hs:
                g = math.dist(c, h["c"])
                if g > 0.5:
                    rings.setdefault((c, round(g, 2), round(min(s["r"] for s in h["steps"] if "cyl" in s), 3)),
                                     []).append(h)
        cand = [(math.dist(c, (x, y)), 2 * g, c, q) for (c, g, _), q in rings.items()
                if len(q) >= 2 and min(math.dist(c, (x, y)), abs(math.dist(c, (x, y)) - g)) <= tol]
        if d.get("span"):                   # printed across the ring, between two extension lines
            ax = v.ax[d["dir"]][0]
            j = OTHER[v.w].index(ax)
            a0, a1 = (v.at(d["dir"], q) for q in d["span"])
            cand = [(0.0, 2 * g, c, q) for (c, g, _), q in rings.items() if len(q) >= 2
                    and abs((a0 + a1) / 2 - c[j]) <= tol and abs(abs(a0 - a1) - 2 * g) <= 2 * tol]
        if not cand:
            return dict(status="unresolved", why="no ring of holes there")
        ok = [c for c in cand if judge(d, c[1])]
        c = max(ok, key=lambda c: len(c[3])) if ok else min(cand, key=lambda c: abs(c[1] - d["value"]))
        a, b = OTHER[v.w]
        ca, cb = self.m.st(a, c[2][0]), self.m.st(b, c[2][1])
        rows = []
        angs = sorted(math.atan2(h["c"][1] - c[2][1], h["c"][0] - c[2][0]) for h in c[3])
        even = all(abs(((q - angs[0]) * len(angs) / (2 * math.pi)) - round((q - angs[0]) * len(angs) / (2 * math.pi)))
                   < 1e-3 for q in angs)
        on_axis = any(abs(math.sin(2 * q)) < 1e-3 or abs(math.cos(2 * q)) < 1e-3 for q in angs)
        for h in c[3]:
            ha, hb = h["vars"]["loc"]
            rows.append(self.m.grad(lambda x, ha=ha, hb=hb: 2 * math.hypot(x[ha] - x[ca], x[hb] - x[cb])))
            if even and on_axis:
                rows.append(self.m.grad(lambda x, ha=ha, hb=hb: math.atan2(x[hb] - x[cb], x[ha] - x[ca])))
        return dict(status="confirmed" if ok else "contradicted", true=c[1], what="circle through %d holes" % len(c[3]),
                    row=rows[0], rows=rows, feat="ring%.3f" % c[1])

    def _sphere(self, d, v):
        """A ball end, printed with S and a diameter sign. Its place is not checked."""
        rs = sorted({b["r"] for b in self.t["blends"] if b["kind"] == "sphere"}, key=lambda r: abs(2 * r - d["value"]))
        if not rs:
            return dict(status="unresolved", why="no ball end on the part")
        k = self.m.size("arc", rs[0])
        return dict(status=judge(d, 2 * rs[0]) or "contradicted", true=2 * rs[0], what="ball end", row={k: 2.0}, var=k,
                    feat="ball", loose=True)

    def _hang(self, d, v):
        """The angle of a hole about a centre, from the level or upright centreline through that centre."""
        m = self.m
        C, H = v.point(*d["p"][:2]), v.point(*d["p"][2:])
        tol = max(self.reach * max(v.scale.values()), 0.02)
        a, b = OTHER[v.w]
        cs = sorted((round(math.dist(c["c"], C), 6), c["vars"][:2], c["c"]) for c in self.t["cyls"] if c["w"] == v.w
                    and math.dist(c["c"], H) > tol)
        hs = sorted([(math.dist(h["c"], H), h["vars"]["loc"], h["c"], h["id"]) for h in self.t["holes"]
                     if h["w"] == v.w] + [(math.dist(q["c"], H), q["vars"][:2], q["c"], "arc%d" % q["id"])
                                          for q in self.t["cyls"] if q["w"] == v.w and not q["full"]],
                    key=lambda q: q[0])
        if not cs or not hs or cs[0][0] > tol or hs[0][0] > tol:
            return dict(status="unresolved", why="no centre and hole there")
        (_, (ca, cb), c), (_, (ha, hb), h, hid) = cs[0], hs[0]
        th = math.degrees(math.atan2(h[1] - c[1], h[0] - c[0])) % 90
        true = min((th, 90 - th), key=lambda q: abs(q - d["value"]))
        return dict(status=judge(d, true, True) or "contradicted", true=true, what="angle of hole %s" % hid,
                    row=m.grad(lambda x: math.atan2(x[hb] - x[cb], x[ha] - x[ca])))

    def _slot(self, d, v):
        x, y = v.point(*d["p"])
        tol = max(self.reach * max(v.scale.values()), 0.02)
        arcs = [c for c in self.t["cyls"] if c["w"] == v.w and not c["full"] and c["concave"]]
        cand = []
        for p, q in itertools.combinations(arcs, 2):
            if abs(p["r"] - q["r"]) < 1e-3:
                mid = [(p["c"][j] + q["c"][j]) / 2 for j in (0, 1)]
                L = math.dist(p["c"], q["c"])
                if L > 1e-3 and math.dist(mid, (x, y)) <= L / 2 + p["r"] + tol:
                    cand.append((math.dist(mid, (x, y)), L, p, q))
        # printed width x length, or length x width; the length may be overall or centre to centre
        one, two = d["value"], d["width"]
        best = None
        for c in sorted(cand, key=lambda c: c[0]):
            r2 = 2 * c[2]["r"]
            for wid, L in ((one, two), (two, one)):
                if abs(r2 - wid) > .05:
                    continue
                k1, k2 = c[2]["vars"], c[3]["vars"]
                whole = abs(c[1] + r2 - L) <= .05
                rows = [{k1[2]: 2.0}]
                if whole or abs(c[1] - L) <= .05:
                    rows.append(self.m.grad(lambda X: math.dist((X[k1[0]], X[k1[1]]), (X[k2[0]], X[k2[1]]))
                                            + (2 * X[k1[2]] if whole else 0)))
                    return dict(status="confirmed", true=L, what="slot", row=rows[1], rows=rows, feat=c[2]["id"])
                best = best or dict(status="contradicted", true=c[1], row=rows[0], rows=rows, feat=c[2]["id"],
                                    what="slot %.4g wide, %.4g between centres, %.4g overall" % (r2, c[1], c[1] + r2))
        return best or dict(status="unresolved", why="no slot of that width there")


def wrong_side(sheet, model, views, flips):
    """Views that show another side than the one they are named after. A view printed by our own program carries its
    name, so it has no freedom left: laid out left for right it is a mirror image. And a blind hole seen from the
    side it opens on has its rim in plain sight; from behind the rim is hidden."""
    out = []
    for n, v in views.items():
        s = sheet["views"][n]
        if not s.get("named"):
            continue
        if flips.get(n):
            out.append("view %s is a mirror image: it is laid out from the opposite side" % n)
            continue
        i, j = OTHER[v.w].index(v.ax["h"][0]), OTHER[v.w].index(v.ax["v"][0])
        blind = [h for h in model.t["holes"] if h["w"] == v.w and not h["thru"] and len(h["open"]) == 1]

        def rim(h, seen):
            r = max([q["r"] for q in h["steps"] if "r" in q] or [0])
            for x, y, q, shown in s["rims"]:
                p = (v.at("h", x), v.at("v", y))
                if shown == seen and abs(q * v.scale["h"] - r) < .02 and math.dist(p, (h["c"][i], h["c"][j])) < .05:
                    return True
            return False
        for h in blind:
            facing = v.toward == h["open"][0]
            twin = any(g is not h and math.dist(g["c"], h["c"]) < .05 and g["open"] != h["open"] for g in blind)
            if not twin and rim(h, not facing) and not rim(h, facing):
                out.append("view %s draws hole %s %s, it opens on the %s side" % (
                    n, h["id"], "hidden" if facing else "in plain sight", "near" if facing else "far"))
    return out


def orient(sheet, model, reach):
    """The way the part was laid on the sheet: the turn (of 24) and, for each side view, which side it shows, that
    fit the drawn outlines and let most printed dimensions touch something. It never looks at our own report."""
    bbox = model.t["bbox"]
    size = [b - a for a, b in zip(*bbox)]
    best = None
    # Views that carry their names say which side they show. What a reader would infer from the callouts facing them
    # is not needed there, and is wrong where a callout says FAR SIDE; of two readings that fit the printed values
    # equally, the one that finds the views drawn as they are named is taken.
    named = any(v.get("named") for v in sheet["views"].values())
    boxed = {n: v for n, v in sheet["views"].items() if v["kind"] in ("ortho", "section") and not v.get("partial")}
    for rot in rotations():
        ratios = []
        err = 0.0
        for n, v in boxed.items():
            x0, y0, x1, y1 = v["box"]
            for tok, L in ((v["r"], x1 - x0), (v["u"], y1 - y0)):
                ratios.append((L, size[rot[_vec(tok)[0]][0]], v))
        # one scale per view, both directions agree
        for n, v in boxed.items():
            r = [(L, S) for L, S, q in ratios if q is v]
            if v.get("knots"):
                continue                # a broken view is not to one scale
            k = max(r, key=lambda q: q[1])
            s = k[0] / k[1] if k[1] else 0
            err += sum(abs(L - S * s) for L, S in r)
        if err > 3.0 * reach * max(1, len(boxed)):
            continue
        flips, score = {}, 0
        for n in sheet["views"]:
            if n not in {**boxed, **{k: 1 for k, v in sheet["views"].items() if v["kind"] in ("ortho", "section")}}:
                continue
            v = sheet["views"][n]
            deep = v.get("deep", "Z") in v["r"] + v["u"]
            got = []
            for fl in ((False, True) if deep else (False,)):
                vs = {n: View(n, v, rot, bbox, fl)}
                for dn, dv in sheet["views"].items():
                    if dv["kind"] == "detail" and dv["parent"] == n:
                        vs[dn] = Detail(dn, dv, vs[n])
                bd = Binder(model, sheet, vs, reach)
                c = 0
                for d in sheet["dims"]:
                    if d["view"] in vs:
                        b = bd.bind(d)
                        st = b["status"]
                        c += {"confirmed": 1.0, "rounded": .9, "contradicted": 0.0, "unresolved": 0.0}[st]
                        h = bd.hole_of(b.get("feat")) if d["kind"] == "dia" and "feat" in b else None
                        if h and h["w"] == vs[d["view"]].w:
                            tw = vs[d["view"]].toward
                            rr = [(q["z"], q.get("r", max(e[1] for e in q["ends"]) if "ends" in q else 0))
                                  for q in h["steps"]]
                            lo_r = min(rr, key=lambda q: q[0][0])[1]
                            hi_r = max(rr, key=lambda q: q[0][1])[1]
                            if named:
                                pass
                            elif not h["thru"] and tw in h["open"] or h["thru"] and (hi_r - lo_r) * tw > 1e-3:
                                c += .1     # a called-out hole is seen from the side it opens, or is widest, on
                        if len(b.get("rows", [])) == 2 and d["kind"] == "linear" and not named:
                            c += .1         # and a pocket with its depth printed from the side it is cut from
                got.append((c, not fl, fl))
            top = max(got)
            flips[n] = top[2]
            score += top[0]
        side = len(wrong_side(sheet, model, make_views(sheet, rot, bbox, flips), flips)) if named else 0
        key = (round(score, 6), -side, -err)
        if best is None or key > best[0]:
            best = (key, rot, flips)
    if best is None:
        return None
    return best[1], best[2], best[0][0]
