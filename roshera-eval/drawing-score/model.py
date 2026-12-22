"""The part as unknowns, and what a sheet pins down.

Every size and position the STEP holds becomes an unknown at its true value. Each printed dimension, and each
drafting convention, is one linearised equation. An unknown is FIXED when its direction lies in the row space, so
"what is still free" and "what is said twice" are both ranks, for lines, circles, angles and slanted faces alike.

Conventions that count without a printed dimension (the same for every sheet):
  square      faces drawn square, parallel or perpendicular are so
  aligned     features, or a corner and a feature, drawn on one line share one position; coaxial features one axis
  tangent     an arc drawn tangent is tangent
  same size   features of the same true size share the size given once (a missing "n x" is an S7 finding)
  symmetric   only about a DRAWN centreline that runs through the part
  equal pitch only where the sheet says "n x pitch"; bolt circle: PCD given, holes evenly spaced and starting on an axis
Never assumed: symmetry with no centreline drawn, or "scale the drawing", or "see the 3D model".
"""
import math
import numpy as np

OTHER = {0: (1, 2), 1: (2, 0), 2: (0, 1)}
AX = "XYZ"
Q = 1e-3


class _Log(dict):
    def __init__(self, base):
        super().__init__(base)
        self.seen = set()

    def __getitem__(self, k):
        self.seen.add(k)
        return super().__getitem__(k)


class Model:
    def __init__(self, t):
        self.t = t
        self.x = {}
        self.features = []
        self.rows = []       # convention rows
        self.unmeasured = [dict(u) for u in t["unread"]]
        self.face = {}       # truth face id -> implicit f(x, a, b) data
        self._build()

    # ── unknowns ─────────────────────────────────────────────────────────
    def st(self, axis, at):
        """The station unknown at a coordinate; features on one line share it."""
        for k, v in self.x.items():
            if k[0] == "S" and k[1] == axis and abs(v - at) < Q:
                return k
        k = ("S", axis, round(at, 4))
        self.x[k] = at
        return k

    def size(self, cls, r):
        for k, v in self.x.items():
            if k[0] == "R" and k[1] == cls and abs(v - r) < Q:
                return k
        k = ("R", cls, round(r, 4))
        self.x[k] = r
        return k

    def feat(self, name, kind, vars_, **k):
        self.features.append(dict(name=name, kind=kind, vars=list(dict.fromkeys(vars_)), **k))

    def grad(self, fn):
        log = _Log(self.x)
        fn(log)
        row = {}
        for k in log.seen:
            h = 1e-5
            hi, lo = dict(self.x), dict(self.x)
            hi[k] += h
            lo[k] -= h
            g = (fn(hi) - fn(lo)) / (2 * h)
            if abs(g) > 1e-9:
                row[k] = g
        return row

    def rule(self, why, fn):
        self.rows.append((why, self.grad(fn)))

    # ── geometry in the plane across an axis ─────────────────────────────
    def implicit(self, i, w):
        a, b = OTHER[w]
        f = self.face.get(i)
        if f is None:
            return None
        k, d = f
        if k == "plane" and d["axis"] != w:
            s = self.st(d["axis"], d["at"])
            return (lambda x, p, s=s, j=0 if d["axis"] == a else 1: p[j] - x[s]), "line"
        if k == "inclined" and d["w"] == w:
            th, of = d["vars"]
            return (lambda x, p: math.cos(x[th]) * p[0] + math.sin(x[th]) * p[1] - x[of]), "line"
        if k == "cyl" and d["w"] == w:
            ca, cb, r = d["vars"]
            return (lambda x, p: math.hypot(p[0] - x[ca], p[1] - x[cb]) - x[r]), "arc"
        return None

    def meet(self, i, j, w, p0):
        """Where faces i and j cross, as a function of the unknowns (Newton from the true point)."""
        f, g = self.implicit(i, w), self.implicit(j, w)
        if not f or not g:
            return None
        f, g = f[0], g[0]

        def fn(x):
            p = list(p0)
            for _ in range(12):
                F = (f(x, p), g(x, p))
                h = 1e-6
                J = [[(q(x, (p[0] + h, p[1])) - q(x, (p[0] - h, p[1]))) / (2 * h),
                      (q(x, (p[0], p[1] + h)) - q(x, (p[0], p[1] - h))) / (2 * h)] for q in (f, g)]
                det = J[0][0] * J[1][1] - J[0][1] * J[1][0]
                if abs(det) < 1e-9:
                    return p
                dx = (F[0] * J[1][1] - F[1] * J[0][1]) / det
                dy = (J[0][0] * F[1] - J[1][0] * F[0]) / det
                p = [p[0] - dx, p[1] - dy]
                if abs(dx) + abs(dy) < 1e-12:
                    break
            return p
        return fn

    # ── build ────────────────────────────────────────────────────────────
    def _build(self):
        t = self.t
        holes_of = {}
        for h in t["holes"]:
            for s in h["steps"]:
                holes_of[s.get("cyl", s.get("cone"))] = h
        for p in t["planes"]:
            self.face[p["id"]] = ("plane", p)
        seen_inc = {}
        for p in t["inclined"]:
            th = math.atan2(p["n"][1], p["n"][0])
            key = (p["w"], round(th, 5), round(p["d"], 3))
            if key not in seen_inc:
                v = (("T", p["w"]) + key[1:], ("D", p["w"]) + key[1:])
                self.x[v[0]], self.x[v[1]] = th, p["d"]
                seen_inc[key] = v
                p["first"] = True
            p["vars"] = seen_inc[key]
            self.face[p["id"]] = ("inclined", p)
        for c in t["cyls"]:
            a, b = OTHER[c["w"]]
            cls = ("bore" if c["concave"] else "boss") if c["full"] else "arc"
            c["vars"] = (self.st(a, c["c"][0]), self.st(b, c["c"][1]), self.size(cls, c["r"]))
            self.face[c["id"]] = ("cyl", c)
            for i in c["ids"]:
                self.face[i] = ("cyl", c)
        # positions along each axis: one feature per distinct square face position
        done = set()
        for p in sorted(t["planes"], key=lambda p: -p["area"]):
            k = self.st(p["axis"], p["at"])
            if k in done:
                continue
            done.add(k)
            self.feat("face %s=%.3f" % (AX[p["axis"]], p["at"]), "face", [k], w=p["axis"])
        # drilled holes and bores
        for h in t["holes"]:
            a, b = OTHER[h["w"]]
            loc = [self.st(a, h["c"][0]), self.st(b, h["c"][1])]
            sizes, cones = [], []
            for s in h["steps"]:
                if "cyl" in s:
                    sizes.append(self.size("bore", s["r"]))
                else:
                    cones.append(s)
            depth = []
            blind_z = None
            if not h["thru"]:
                # the full-diameter depth; a drill point below it carries no dimension by convention
                zs = [s["z"] for s in h["steps"] if "cyl" in s]
                blind_z = max(z[1] for z in zs) if h["open"] == [-1] else min(z[0] for z in zs)
                depth.append(self.st(h["w"], blind_z))
            h["vars"] = {"loc": loc, "sizes": sizes, "depth": depth}
            h["blind_z"] = blind_z
            cyl = [s for s in h["steps"] if "cyl" in s]
            for s in cones:
                big = max(s["ends"], key=lambda e: e[1])
                small = min(s["ends"], key=lambda e: e[1])
                if small[1] < 1e-6 or (not h["thru"] and blind_z is not None and (
                        s["z"][0] >= blind_z - 1e-6 if h["open"] == [-1] else s["z"][1] <= blind_z + 1e-6)):
                    s["role"] = "drill point"
                    continue
                # the 118 or 120 degree shoulder a bigger drill leaves above a smaller one is not a countersink
                if 58.5 < s["half_deg"] < 60.5 and all(any(abs(z - q["z"][j]) < 1e-3 for q in h["steps"] if "cyl" in q
                                                           for j in (0, 1)) for z in s["z"]):
                    s["role"] = "drill point"
                    continue
                s["big"] = self.size("cone", big[1])
                s["ang"] = ("A", round(s["half_deg"], 3))
                self.x[s["ang"]] = math.radians(s["half_deg"])
                base = next((q for q in h["steps"] if "cyl" in q and abs(q["r"] - small[1]) < Q), None)
                s["base"] = self.size("bore", base["r"]) if base else None
                if big[1] - small[1] < 0.35 * small[1]:
                    s["role"] = "mouth chamfer"         # a broken edge, given by "C" or a general note
                    self.feat("mouth chamfer O%.4g of %s" % (2 * big[1], h["id"]), "mouth", [s["big"], s["ang"]],
                              w=h["w"])
                    continue
                s["role"] = "countersink"
                sizes += [s["big"], s["ang"]]
            for s1, s2 in zip(cyl, cyl[1:]):        # a step floor inside the hole is its own depth
                z = s1["z"][1]
                if any(k[0] == "S" and k[1] == h["w"] and abs(self.x[k] - z) < Q for k in self.x):
                    depth.append(self.st(h["w"], z))
            self.feat("%s %s hole at (%.2f, %.2f)" % (h["id"], "/".join("O%.4g" % (2 * s["r"]) for s in cyl), *h["c"]),
                      "hole", loc + sizes + depth, w=h["w"], hole=h["id"], sizes=sizes, loc=loc, depth=depth)
        # a floor inside a hole is that hole's depth, not a second feature
        deep = {k for f in self.features if f["kind"] == "hole" for k in f["depth"]}
        self.features = [f for f in self.features if f["kind"] != "face" or f["vars"][0] not in deep]
        for c in t["cyls"]:
            if c["full"] and c["concave"]:
                continue
            nm = "boss" if c["full"] else "corner" if c["rolled"] else "arc"
            self.feat("%s R%.4g at (%.2f, %.2f)" % (nm, c["r"], *c["c"]), nm, c["vars"], w=c["w"], cyl=c["id"])
        for p in t["inclined"]:
            if p.get("first"):
                self.feat("slanted face %.2f deg along %s" % (math.degrees(self.x[p["vars"][0]]), AX[p["w"]]),
                          "slanted", p["vars"], w=p["w"], inc=p["id"])
        # cones that are not hole countersinks: chamfered edges and tapers
        for k in t["cones"]:
            if k["id"] in holes_of:
                continue
            ang = ("A", round(k["half_deg"], 3))
            self.x[ang] = math.radians(k["half_deg"])
            v = [ang]
            ends = []
            for z, r in k["ends"]:
                known = [q for q in self.x if q[0] == "S" and q[1] == k["w"] and abs(self.x[q] - z) < Q]
                zk = known[0] if known else ("Z", k["w"], round(z, 3), round(r, 3))
                self.x.setdefault(zk, z)
                cyl = next((c for c in t["cyls"] if c["w"] == k["w"] and math.dist(c["c"], k["c"]) < Q
                            and abs(c["r"] - r) < Q), None)
                rk = cyl["vars"][2] if cyl else self.size("cone", r)
                ends.append((zk, rk))
                v += [zk, rk]
            sgn = 1 if (k["ends"][1][1] - k["ends"][0][1]) * (k["ends"][1][0] - k["ends"][0][0]) > 0 else -1
            # an end that only runs into a rolled edge is not a size: the taper is told by its angle and its place
            place = ("K", k["w"], round(k["half_deg"], 3), round(k["ends"][0][1] - sgn * k["ends"][0][0] * math.tan(
                self.x[ang]), 3))
            self.x[place] = k["ends"][0][1] - sgn * k["ends"][0][0] * math.tan(self.x[ang])
            for zk, rk in ends:
                self.rule("cone", lambda x, a=ang, z=zk, r=rk, s=sgn, p=place: x[r] - x[p] - s * x[z] * math.tan(x[a]))
            v = [ang, place]
            k["vars"] = {"ang": ang, "ends": ends, "place": place, "sgn": sgn}
            loose = all(q[0] == "Z" for q, _ in ends)      # both ends only run into rolled edges
            self.feat("cone %.4g deg along %s at z %.2f..%.2f" % (2 * k["half_deg"], AX[k["w"]], k["ends"][0][0],
                      k["ends"][1][0]), "cone", v, w=k["w"], cone=k["id"], loose=loose and place)
        radii = {}
        for b in t["blends"]:
            radii.setdefault(round(b["r"], 3), []).append(b)
        for r, bs in radii.items():
            self.feat("%d rolled edge faces R%.4g" % (len(bs), r), "blend", [self.size("arc", bs[0]["r"])], w=None)
        # tangency
        for c in t["corners"]:
            if not c["tangent"]:
                continue
            i, j = c["f"]
            fi, fj = self.face.get(i), self.face.get(j)
            if not fi or not fj:
                continue
            if fi[0] != "cyl":
                fi, fj, i, j = fj, fi, j, i
            if fi[0] != "cyl":
                continue
            ca, cb, r = fi[1]["vars"]
            if fj[0] == "cyl":
                a2, b2, r2 = fj[1]["vars"]
                dist = math.dist(fi[1]["c"], fj[1]["c"])
                outer = abs(dist - (fi[1]["r"] + fj[1]["r"])) < 1e-2
                self.rule("tangent", lambda x, o=outer, ca=ca, cb=cb, r=r, a2=a2, b2=b2, r2=r2: math.hypot(
                    x[ca] - x[a2], x[cb] - x[b2]) - ((x[r] + x[r2]) if o else abs(x[r] - x[r2])))
            else:
                g = self.implicit(j, c["w"])
                if g:
                    s = 1 if g[0](self.x, (self.x[ca], self.x[cb])) > 0 else -1
                    self.rule("tangent", lambda x, g=g[0], s=s, ca=ca, cb=cb, r=r: g(x, (x[ca], x[cb])) - s * x[r])
        # a corner drawn level with another feature is level with it
        for c in t["corners"]:
            if c["tangent"] or not any(self.face.get(i, ("",))[0] == "inclined" for i in c["f"]):
                continue
            fn = self.meet(c["f"][0], c["f"][1], c["w"], c["p"])
            for j, ax in enumerate(OTHER[c["w"]]):
                k = next((k for k, v in self.x.items() if k[0] == "S" and k[1] == ax and abs(v - c["p"][j]) < Q), None)
                if fn and k:
                    self.rule("aligned", lambda x, fn=fn, j=j, k=k: fn(x)[j] - x[k])
        # a hole that opens on a round side starts from the crown of that side
        for h in t["holes"]:
            for z in h["z"]:
                for c in t["cyls"]:
                    if c["w"] == h["w"] or c["concave"]:
                        continue
                    j = OTHER[c["w"]].index(h["w"])
                    for s in (1, -1):
                        if abs(c["c"][j] + s * c["r"] - z) < 0.05 and any(
                                k[0] == "S" and k[1] == h["w"] and abs(v - z) < Q for k, v in self.x.items()):
                            k, cv, r = self.st(h["w"], z), c["vars"][j], c["vars"][2]
                            self.rows.append(("crown", {k: 1.0, cv: -1.0, r: -float(s)}))
        # square and parallel among slanted faces
        th = sorted({p["vars"][0] for p in t["inclined"]}, key=str)
        for i, u in enumerate(th):
            for v in th[i + 1:]:
                if u[1] == v[1]:
                    d = abs(self.x[u] - self.x[v]) % (math.pi / 2)
                    if min(d, math.pi / 2 - d) < 1e-6:
                        self.rule("square", lambda x, u=u, v=v: x[u] - x[v])

    def fixed(self, rows):
        """-> (is_fixed(var), rank). One position on each axis is the place the maker starts from; the best is taken."""
        keys = list(self.x)
        ix = {k: n for n, k in enumerate(keys)}

        def mat(rs):
            m = np.zeros((len(rs), len(keys)))
            for n, r in enumerate(rs):
                for k, g in r.items():
                    m[n, ix[k]] = g
                nn = np.linalg.norm(m[n])
                if nn > 0:
                    m[n] /= nn
            return m
        pins = []
        for ax in range(3):
            pins.append({k: 1.0 for k in keys if (k[0] == "S" or k[0] == "Z") and k[1] == ax})
        # Moving the whole part moves slanted faces too, so the start point is a choice of station, not a sum.
        best = None
        base = mat(rows)
        cands = []
        for ax in range(3):
            ks = [k for k in keys if k[0] == "S" and k[1] == ax]
            deg = {k: int(np.count_nonzero(base[:, ix[k]])) if len(base) else 0 for k in ks}
            cands.append(sorted(ks, key=lambda k: -deg[k])[:4] or [None])
        chosen = []
        for ax in range(3):         # the axes are nearly separate, so each start is chosen on its own
            top = None
            for k in cands[ax]:
                rs = [dict(r) for r in rows] + [{q: 1.0} for q in chosen if q] + ([{k: 1.0}] if k else [])
                n = len(self._free(mat(rs), keys))
                if top is None or n < top[0]:
                    top = (n, k)
            chosen.append(top[1])
        rs = rows + [{q: 1.0} for q in chosen if q]
        free = self._free(mat(rs), keys)
        return lambda k: k not in free, chosen

    @staticmethod
    def _free(m, keys):
        if not len(m):
            return set(keys)
        _, s, vt = np.linalg.svd(m, full_matrices=True)
        rank = int((s > 1e-7).sum())
        null = vt[rank:]
        return {k for n, k in enumerate(keys) if null.size and np.abs(null[:, n]).max() > 1e-6}


def dependent(rows_first, row):
    """True when `row` adds nothing to rows_first (they already say it)."""
    if not rows_first:
        return False
    keys = sorted({k for r in rows_first + [row] for k in r}, key=str)
    ix = {k: n for n, k in enumerate(keys)}
    m = np.zeros((len(rows_first), len(keys)))
    for n, r in enumerate(rows_first):
        for k, g in r.items():
            m[n, ix[k]] = g
    v = np.zeros(len(keys))
    for k, g in row.items():
        v[ix[k]] = g
    sol, *_ = np.linalg.lstsq(m.T, v, rcond=None)
    return float(np.abs(m.T @ sol - v).max()) < 1e-6
