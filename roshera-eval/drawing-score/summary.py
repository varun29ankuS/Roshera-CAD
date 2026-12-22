#!/usr/bin/env python3
"""Row by row: the human sheets against ours, over runs/scores/. Failures and sheets that did not come out count 0.
Writes runs/scores/table.md. The headline is the worst row, never an average."""
import collections, glob, json, os, re, statistics as st, sys
import guard
sys.stdout.reconfigure(encoding="utf-8")
D = os.path.join(guard.HERE, "runs", "scores")
A = {w: [json.load(open(f, encoding="utf-8")) for f in sorted(glob.glob(os.path.join(D, "*.%s.json" % w)))] for w in ("human", "ours")}
NAME = dict(G1="Comes out in time, SVG PDF DXF", G2="No wrong value", G3="Every hole called out", G4="Can be made from the sheet alone",
            S1="Nothing missing (derived)", S2="Nothing said twice", S3="Right views", S4="Inside features told", S5="No overlaps",
            S6="Readable at print size", S7="Holes called out properly", S8="Tolerances, datums, frames", S9="Nothing invented",
            S10="Standards", S11="Agrees with the human sheet")
out = ["| Row | | Human: pass / fail / not measured / n.a. | median | lowest | Ours: pass / fail / not measured / n.a. | median | lowest |",
       "|---|---|---|---|---|---|---|---|"]
for k in NAME:
    cells = []
    for w in ("human", "ours"):
        c = collections.Counter(r["rows"][k]["status"] for r in A[w])
        v = [r["rows"][k]["score"] for r in A[w] if r["rows"][k]["status"] in ("pass", "fail") and r["rows"][k]["score"] is not None]
        cells.append("%d / %d / %d / %d | %s | %s" % (c["pass"], c["fail"], c["not measured"], c["not applicable"],
                                                       round(st.median(v)) if v else "-", min(v) if v else "-"))
    out.append("| %s | %s | %s | %s |" % (k, NAME[k], *cells))
for w in ("human", "ours"):
    g = sum(1 for r in A[w] if not r["gates_failed"] and not r["gates_not_measured"])
    q = sum(1 for r in A[w] if not r["gates_failed"])
    worst = collections.Counter(r["worst"][0] for r in A[w])
    ws = [r["worst"][1] or 0 for r in A[w]]
    both = ("G2", "G3", "G4", "S1", "S2", "S3", "S4", "S7")      # S5 is by eye on one side, measured on the other
    like = [min([r["rows"][k]["score"] for k in both if r["rows"][k]["status"] in ("pass", "fail")
                 and r["rows"][k]["score"] is not None] or [0]) for r in A[w]]
    no9 = [min([v["score"] for k, v in r["rows"].items() if k != "S9" and v["status"] in ("pass", "fail")
                and v["score"] is not None] or [0]) for r in A[w]]
    out.append("\n%s without S9: median worst row %s" % (w, st.median(no9)))
    out.append("\n%s: %d sheets, all gates passed %d (no gate failed %d); headline (worst row) median %s; worst row is %s. "
               "On the eight rows measured the same way on both, median worst row %s." % (w, len(A[w]), g, q, st.median(ws), worst.most_common(5), st.median(like)))
t = "\n".join(out)
open(os.path.join(D, "table.md"), "w", encoding="utf-8").write(t + "\n")
print(t)
for w in ("human", "ours"):
    c, sh = collections.Counter(), collections.Counter()
    for r in A[w]:
        if "no sheet came out" in r["rows"]["G4"]["findings"]:
            c["no sheet"] += 1
            continue
        kinds = {"hole" if re.match(r"H\d", f) else "chamfer or slant" if f.startswith(("slanted", "cone", "mouth")) else
                 "face" if f.startswith("face") else "arc or corner" for f in r["rows"]["G4"]["findings"]}
        for q in kinds:
            sh[q] += 1
        if kinds == {"chamfer or slant"}:
            sh["ONLY chamfers or slants"] += 1
        c["centred, no centreline"] += bool(r["rows"]["G4"].get("would_pass_if_centred"))
        c["values"] += r["rows"]["G2"].get("values", 0)
        c["wrong"] += len(r["rows"]["G2"]["findings"])
        c["unresolved"] += len(r["rows"]["G2"].get("unresolved", []))
        for f in r["rows"]["S10"]["findings"]:
            c["S10 " + f] += 1
    print(w, dict(sh), dict(c))
