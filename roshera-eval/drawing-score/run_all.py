#!/usr/bin/env python3
"""Score every work part: the human sheet and ours.   python run_all.py [--ours runs/ours_rel1] [--only id,id] [--final]
Writes runs/scores/<id>.human.json, <id>.ours.json and runs/scores/table.md."""
import argparse, json, os, sys, time
import guard, score, truth
from sheet import parse_text
sys.stdout.reconfigure(encoding="utf-8")
ap = argparse.ArgumentParser()
ap.add_argument("--ours", default=os.path.join(guard.HERE, "runs", "ours_rel1"))
ap.add_argument("--only", default="")
ap.add_argument("--quiet", action="store_true")
ap.add_argument("--final", action="store_true")
a = ap.parse_args()
sp = guard.split()
ids = sp["held_out"] if a.final else sp["work"]
if a.only:
    ids = a.only.split(",")
out = os.path.join(guard.HERE, "runs", "scores")
os.makedirs(out, exist_ok=True)
review = {}
rp = os.path.join(guard.HERE, "human", "REVIEW.txt")
if os.path.isfile(rp):
    for l in open(rp, encoding="utf-8"):
        q = [x.strip() for x in l.split("|")]
        if len(q) == 5 and q[3] == "reader":
            review.setdefault(q[0], {})[(q[1], q[2])] = q[4]
for p in ids:
    guard.allow(part_id=p, final=a.final)
    step = os.path.join(guard.DATA, "final_step" if a.final else "work_step", p + ".step")
    t = truth.read(step, a.final)
    hp = os.path.join(guard.HERE, "human", p + ".txt")
    h = parse_text(hp) if os.path.isfile(hp) else None
    if h:
        h["review"] = review.get(p, {})
    t0 = time.time()
    if h:
        r = score.score(t, h)
        json.dump(r, open(os.path.join(out, p + ".human.json"), "w", encoding="utf-8"), indent=1, ensure_ascii=False, default=str)
        if not a.quiet:
            print("HUMAN", score.show(r)[:3500], flush=True)
    d = os.path.join(a.ours, p)
    run = json.load(open(d + ".run.json")) if os.path.isfile(d + ".run.json") else None
    if run:
        svgp = os.path.join(d, "ours.svg")
        if os.path.isfile(svgp):
            ok = {k: os.path.isfile(os.path.join(d, "ours." + k)) and os.path.getsize(os.path.join(d, "ours." + k)) > 200
                  for k in ("svg", "pdf", "dxf")}
            r = score.score(t, score.load_sheet(svgp), h, run["seconds"], ok)
        else:       # no sheet is a zero on every row, not a gap
            r = dict(id=p, rows={k: score.row("fail", 0, ["no sheet came out"]) for k in score.GATES + score.SCORES},
                     gates_failed=list(score.GATES), gates_not_measured=[], worst=["G1", 0], dims=0, bound=[])
        json.dump(r, open(os.path.join(out, p + ".ours.json"), "w", encoding="utf-8"), indent=1, ensure_ascii=False, default=str)
        if not a.quiet:
            print("OURS ", score.show(r)[:3500], flush=True)
    print("%s done %.1f s" % (p, time.time() - t0), flush=True)
