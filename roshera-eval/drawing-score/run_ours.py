#!/usr/bin/env python3
"""Draw every work part with a copied `drawing_bench` program:  python run_ours.py exe/<copy>.exe runs/<label>
One part at a time, 60 s each. A part with no sheet stays in the results and scores zero. Then: run_all.py --ours runs/<label>"""
import json, os, subprocess, sys, time
import guard
exe, out = os.path.abspath(sys.argv[1]), os.path.abspath(sys.argv[2])
final = "--final" in sys.argv
os.makedirs(out, exist_ok=True)
for p in guard.split()["held_out" if final else "work"]:
    guard.allow(part_id=p, final=final)
    step = os.path.join(guard.DATA, "final_step" if final else "work_step", p + ".step")
    t = time.time()
    try:
        r = subprocess.run([exe, p, step, out], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=60)
        code, tail = r.returncode, r.stdout.decode("utf-8", "replace").strip()[-300:]
    except subprocess.TimeoutExpired:
        code, tail = "TIMEOUT", ""
    json.dump({"code": code, "seconds": round(time.time() - t, 2), "tail": tail, "exe": os.path.basename(exe)},
              open(os.path.join(out, p + ".run.json"), "w", encoding="utf-8"))
    print(p, code, "%.1f s" % (time.time() - t), "sheet" if os.path.isfile(os.path.join(out, p, "ours.svg")) else "NO SHEET", flush=True)
