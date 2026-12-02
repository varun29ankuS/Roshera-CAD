#!/usr/bin/env python3
"""Step 2 of the station-graph spec: measure the kernel's station graph against
the reference drawings, by face.

usage: python -I station_vs_refs.py runs/<label> [--json out.json]

For every sure or likely mark of the 7 reference parts (refs/marks/<id>.json),
score_marks.py says whether our sheet states it (found), locates it through a
chain of other dimensions (derivable), or not at all. The certificate's
station graph (summary.json -> certificate.station_completeness) names the
stations the sheet locates by nothing, by their faces. The graph is right
when:

- a reference the sheet does not locate at all has an end on a face the graph
  reports unlocated (the graph ASKS for it): its RECALL;
- a reference the sheet states, or locates through a chain, has no end on such
  a face (the graph does not cry wolf): the CONTROL.

A reference the sheet does not locate and the graph does not ask for is
sorted by its ends: an end on a blend the graph exempts (amendment 1) or on a
face no axis station covers is the graph being BLIND there, an honest gap of
its own; both ends on located stations means the graph and score_marks.py
DISAGREE, and one of the two is wrong.

Faces, not offsets, are compared: the certificate works in the sheet's frame
(a squared or turned part), the marks in the model's, and face ids are the
same in both. The comparison is meaningful only where our face numbering is
OCCT's, which score_marks.py checks before it scores a part.
"""

import argparse
import json
import os
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
PARTS = ("101", "102", "107", "110", "114", "125", "130")


def end_faces(end):
    if "plane" in end:
        return set(end["plane"])
    if "axis_of" in end:
        return set(end["axis_of"])
    if "tangent_of" in end:
        return {end["tangent_of"]}
    return set()


def mark_ends(mark):
    """Every end of every drawn instance of a mark, as face sets."""
    out = []
    instances = [{"ends": mark.get("ends")}] + list(mark.get("also") or [])
    for inst in instances:
        if inst.get("ends"):
            out.append([end_faces(e) for e in inst["ends"]])
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("run")
    ap.add_argument("--json")
    args = ap.parse_args()
    run = os.path.normpath(args.run)
    label = os.path.basename(run)

    scored_path = os.path.join(run, "marks_scored.json")
    subprocess.run(
        [sys.executable, "-I", os.path.join(HERE, "score_marks.py"), run, "--json", scored_path],
        check=True,
        capture_output=True,
    )
    with open(scored_path, encoding="utf-8") as f:
        scored = json.load(f)[label]

    totals = {
        "asked": 0,
        "not_asked": 0,
        "blind_blend": 0,
        "blind_not_covered": 0,
        "disagree": 0,
        "control_ok": 0,
        "control_flagged": 0,
    }
    rows = {}
    for pid in PARTS:
        summary_path = os.path.join(run, pid, "summary.json")
        if not os.path.exists(summary_path) or pid not in scored:
            continue
        with open(summary_path, encoding="utf-8") as f:
            summary = json.load(f)
        sc = (summary.get("certificate") or {}).get("station_completeness")
        if not sc:
            rows[pid] = {"skipped": "no station graph on the certificate"}
            continue
        missing_faces = set()
        for axis in sc["per_axis"]:
            for group in axis["missing"]:
                missing_faces.update(group["faces"])
        with open(os.path.join(HERE, "refs", "marks", f"{pid}.json"), encoding="utf-8") as f:
            marks = {m["ref_index"]: m for m in json.load(f)["marks"]}
        blends = set(sc.get("blend_faces", []))
        uncovered = set(sc.get("not_covered", []))
        part = {k: [] for k in totals}
        for m in scored[pid]["marks"]:
            if m["confidence"] not in ("sure", "likely"):
                continue
            mark = marks[m["ref_index"]]
            instances = mark_ends(mark)
            flagged = any(any(faces & missing_faces for faces in ends) for ends in instances)
            located = m.get("face_found") or any(i.get("derivable") for i in m.get("instances", []))
            tag = f"{m['ref_index']}:{m['ref_value']}"
            if located:
                part["control_flagged" if flagged else "control_ok"].append(tag)
            elif flagged:
                part["asked"].append(tag)
            else:
                part["not_asked"].append(tag)
                ends = [faces for inst in instances for faces in inst]
                if any(faces and faces <= blends for faces in ends):
                    part["blind_blend"].append(tag)
                elif any(not faces or faces <= uncovered for faces in ends):
                    part["blind_not_covered"].append(tag)
                else:
                    part["disagree"].append(tag)
        for k in totals:
            totals[k] += len(part[k])
        rows[pid] = {
            **part,
            "axes": [
                f"{a['axis']} {a['located']}/{a['stations']}" + (" ok" if not a["missing"] else "")
                for a in sc["per_axis"]
            ],
            "not_covered": len(sc.get("not_covered", [])),
            "unresolved": len(sc.get("unresolved", [])),
        }

    print(f"== {label}: the station graph against the marked references (sure + likely)")
    print("part  asked  not-asked | control ok  flagged | axes located/stations")
    for pid in PARTS:
        r = rows.get(pid)
        if not r:
            continue
        if "skipped" in r:
            print(f"{pid}   {r['skipped']}")
            continue
        print(
            f"{pid}   {len(r['asked']):5}  {len(r['not_asked']):9} | {len(r['control_ok']):10}  "
            f"{len(r['control_flagged']):7} | {', '.join(r['axes'])}"
        )
    unlocated = totals["asked"] + totals["not_asked"]
    located = totals["control_ok"] + totals["control_flagged"]
    print(
        f"RECALL: the graph asks for {totals['asked']}/{unlocated} references the sheet does not locate"
        + (f" ({100 * totals['asked'] / unlocated:.0f}%)" if unlocated else "")
    )
    print(
        f"  not asked: {totals['blind_blend']} end on an exempt blend, "
        f"{totals['blind_not_covered']} end on a face no station covers, "
        f"{totals['disagree']} both ends located (the graph and score_marks disagree)"
    )
    for pid in PARTS:
        r = rows.get(pid) or {}
        for k in ("blind_blend", "blind_not_covered", "disagree"):
            if r.get(k):
                print(f"    {pid} {k}: {', '.join(r[k])}")
    print(
        f"CONTROL: {totals['control_ok']}/{located} located references have no end flagged"
        + (f" ({100 * totals['control_ok'] / located:.0f}%)" if located else "")
    )
    if args.json:
        with open(args.json, "w", encoding="utf-8") as f:
            json.dump({"totals": totals, "parts": rows}, f, indent=1)


if __name__ == "__main__":
    main()
