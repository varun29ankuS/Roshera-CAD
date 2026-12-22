#!/usr/bin/env python3
"""Section benchmark: every bench part cut on many planes by the kernel and
by FreeCAD (OCCT), areas compared.

    python -I section_bench.py --out runs/<label> [--only 110,114] [--jobs 2]

`ROSHERA_SECTION_EXE` is the built export-engine example `section_probe`; the
part folders are bench.py's. FreeCAD's areas are kept in `<out>/../sections-occt`
and reused while the planes stay the same. Per cut the verdict is:

  agree     areas within 0.1 % (or 0.02 mm2)
  WRONG     both OCCT readings agree with each other and not with ours
  behind    as WRONG, but ours is OCCT's area 1e-4 mm behind the plane: the
            plane holds a face, and ours cuts what stands behind it
  refused   ours is a typed refusal
  no-oracle OCCT gave nothing usable, or its two readings differ and ours
            matches neither
"""
import argparse
import json
import os
import subprocess
from concurrent.futures import ThreadPoolExecutor

import importlib.util

HERE = os.path.dirname(os.path.abspath(__file__))
spec = importlib.util.spec_from_file_location("bench", os.path.join(HERE, "bench.py"))
bench = importlib.util.module_from_spec(spec)
spec.loader.exec_module(bench)

EXE = bench.env("ROSHERA_SECTION_EXE",
                os.path.join(bench.REPO, "roshera-backend", "target", "release", "examples", "section_probe.exe"))
LIMIT_S = int(bench.env("ROSHERA_SECTION_LIMIT_S", "300"))


def near(a, b):
    return a is not None and b is not None and abs(a - b) <= max(0.02, 1e-3 * abs(b))


def verdict(cut):
    if not cut["ok"]:
        return "refused"
    s, c = cut.get("occt_slice"), cut.get("occt_common")
    if near(cut["area"], s) or near(cut["area"], c):
        return "agree"
    return "WRONG" if near(s, c) else "no-oracle"


def one(part, out, occt):
    pid = part["id"]
    ours = os.path.join(out, pid + ".json")
    ok, secs, tail = bench.run([EXE, part["step"], ours], LIMIT_S)
    doc = bench.load(ours) if ok else None
    if not doc:
        return {"id": pid, "error": tail[-200:], "s": secs, "cuts": []}
    planes = [(c["o"], c["n"]) for c in doc["cuts"]]
    kept = os.path.join(occt, pid + ".json")
    ref = bench.load(kept)
    if not ref or [(c["o"], c["n"]) for c in ref["cuts"]] != planes:
        bench.run([bench.FREECADCMD, os.path.join(HERE, "section_check.py")], LIMIT_S,
                  {"SECTION_IN": ours, "SECTION_OUT": kept})
        ref = bench.load(kept)
    for i, c in enumerate(doc["cuts"]):
        if ref and i < len(ref["cuts"]):
            for k in ("occt_slice", "occt_common"):
                c[k] = ref["cuts"][i].get(k)
        c["verdict"] = verdict(c)
    odd = [c for c in doc["cuts"] if c["verdict"] == "WRONG"]
    if odd:
        asked = ours + ".behind"
        step = 1e-4
        back = [dict(c, o=[a - step * b for a, b in zip(c["o"], c["n"])]) for c in odd]
        with open(asked, "w", encoding="utf-8") as f:
            json.dump(dict(doc, cuts=back), f)
        bench.run([bench.FREECADCMD, os.path.join(HERE, "section_check.py")], LIMIT_S,
                  {"SECTION_IN": asked, "SECTION_OUT": asked})
        for c, b in zip(odd, (bench.load(asked) or {"cuts": []})["cuts"]):
            if near(c["area"], b.get("occt_slice")) and near(c["area"], b.get("occt_common")):
                c["verdict"] = "behind"
        os.remove(asked)
    with open(ours, "w", encoding="utf-8") as f:
        json.dump(doc, f)
    return {"id": pid, "s": secs, "cuts": doc["cuts"]}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", required=True)
    ap.add_argument("--only")
    ap.add_argument("--set", default="all")
    ap.add_argument("--jobs", type=int, default=2)
    a = ap.parse_args()
    out = os.path.abspath(a.out)
    occt = os.path.join(os.path.dirname(out), "sections-occt")
    os.makedirs(out, exist_ok=True)
    os.makedirs(occt, exist_ok=True)
    only = set(a.only.split(",")) if a.only else None
    todo = [p for p in bench.parts(a.set) if not only or p["id"] in only]
    total = {}
    with ThreadPoolExecutor(a.jobs) as pool:
        for r in pool.map(lambda p: one(p, out, occt), todo):
            n = {}
            for c in r["cuts"]:
                n[c["verdict"]] = n.get(c["verdict"], 0) + 1
                total[c["verdict"]] = total.get(c["verdict"], 0) + 1
            slow = max([c["ms"] for c in r["cuts"]] or [0])
            print("%-12s %5.1f s  worst cut %6.0f ms  %s %s" % (r["id"], r["s"], slow, n, r.get("error", "")),
                  flush=True)
            for c in r["cuts"]:
                if c["verdict"] in ("WRONG", "no-oracle"):
                    print("    %s o=%s n=%s ours=%s occt=%s / %s" % (
                        c["verdict"], c["o"], c["n"], c.get("area"), c.get("occt_slice"), c.get("occt_common")))
    print("TOTAL", total)


main()
