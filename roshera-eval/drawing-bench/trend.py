#!/usr/bin/env python3
"""Are the automatic sheets getting better? One row per full bench run.

    python -X utf8 -I trend.py [runs/<label> ...] [--csv out.csv]

With no run named, every run under runs/ that drew at least 40 CADGenBench
parts is taken, oldest first. Each row is measured on the CADGenBench parts
alone (ids 101-150), so runs that also drew the NIST parts compare fairly:

  drawn        parts whose sheet was built
  complete     sheets the certificate calls complete (our dimension table)
  sound        sheets the certificate calls sound
  not_dim      dimensions the table owes that the sheet does not print
  inked        dimensions printed
  refs_paren   dimensions printed as references "(54)"
  fill_med     median sheet utilization (paper the views and dimensions use)
  big_paper    sheets on A0 or A1
  below_bar    layout findings below the craft bar (spaces.json)
  ms_med       median sheet build time, ms (the bench builds debug)
  located      stations the station graph locates / all stations (if recorded)
  refs_face    sure+likely reference dimensions our sheet states, found by
               face (score_marks.py; the 7 marked parts), when the run has
               the OCCT face maps it needs
  nudges/part  median count of rules graded nudge per part (the guidance
               rulebook's drafting, existing and reading packs; summary.json
               "rules"), when the run recorded them
  rules_ms     median time the rulebook took per part, ms

Lower is better for not_dim, big_paper, below_bar, ms_med, nudges/part,
rules_ms; higher for the rest.
"""
import argparse
import csv
import json
import os
import re
import subprocess
import sys

HERE = os.path.dirname(os.path.abspath(__file__))
RUNS = os.path.join(HERE, "runs")


def summaries(run):
    out = {}
    for name in os.listdir(run):
        if not (name.isdigit() and 101 <= int(name) <= 150):
            continue
        p = os.path.join(run, name, "summary.json")
        if os.path.isfile(p):
            try:
                with open(p, encoding="utf-8") as f:
                    out[name] = json.load(f)
            except (OSError, json.JSONDecodeError):
                pass
    return out


def median(v):
    v = sorted(x for x in v if x is not None)
    return v[len(v) // 2] if v else None


def refs_face(run):
    """sure+likely found by face, from score_marks.py, as 'n/m'."""
    try:
        out = subprocess.run(
            [sys.executable, "-X", "utf8", "-I", os.path.join(HERE, "score_marks.py"), run],
            capture_output=True, text=True, encoding="utf-8", timeout=600,
        ).stdout
    except (OSError, subprocess.TimeoutExpired):
        return None
    m = re.search(r"sure\+likely: face (\d+)/(\d+)", out)
    return f"{m.group(1)}/{m.group(2)}" if m and m.group(2) != "0" else None


def row(run):
    s = summaries(run)
    done = [v for v in s.values() if v.get("stage") == "done"]
    cert = [v.get("certificate") or {} for v in done]
    sheet = [v.get("sheet") or {} for v in done]
    axes = [
        a
        for c in cert
        for a in ((c.get("station_completeness") or {}).get("per_axis") or [])
    ]
    labels = [d.get("label", "") for sh in sheet for d in (sh.get("inked") or [])]
    return {
        "run": os.path.basename(run.rstrip("/\\")),
        "drawn": f"{len(done)}/{len(s)}",
        "complete": sum(1 for c in cert if c.get("complete")),
        "sound": sum(1 for c in cert if c.get("sound")),
        "not_dim": sum((c.get("counts") or {}).get("not_dimensioned") or 0 for c in cert),
        "inked": sum(sh.get("dimensions_inked") or 0 for sh in sheet),
        "refs_paren": sum(1 for l in labels if l.startswith("(") and l.endswith(")")),
        "fill_med": round(100 * (median([(v.get("quality") or {}).get("sheet_utilization") for v in done]) or 0), 1),
        "big_paper": sum(1 for sh in sheet if sh.get("size") in ("A0", "A1")),
        "below_bar": sum((v.get("spaces") or {}).get("below_bar") or 0 for v in done),
        "ms_med": median([sh.get("ms") for sh in sheet]),
        "located": (
            f"{sum(a.get('located', 0) for a in axes)}/{sum(a.get('stations', 0) for a in axes)}"
            if axes
            else None
        ),
        "refs_face": refs_face(run),
        "nudges/part": median(
            [((v.get("rules") or {}).get("by_grade") or {}).get("nudge", 0) for v in done if v.get("rules")]
        ),
        "rules_ms": median([(v.get("rules") or {}).get("ms") for v in done if v.get("rules")]),
    }


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("runs", nargs="*")
    ap.add_argument("--csv")
    a = ap.parse_args()
    runs = a.runs or sorted(
        (os.path.join(RUNS, d) for d in os.listdir(RUNS) if os.path.isdir(os.path.join(RUNS, d))),
        key=os.path.getmtime,
    )
    rows = [r for r in (row(r) for r in runs) if int(r["drawn"].split("/")[1]) >= 40]
    if not rows:
        print("no full runs")
        return
    cols = list(rows[0].keys())
    widths = {c: max(len(c), *(len(str(r[c])) for r in rows)) for c in cols}
    print("  ".join(c.ljust(widths[c]) for c in cols))
    for r in rows:
        print("  ".join(str(r[c]).ljust(widths[c]) for c in cols))
    if a.csv:
        with open(a.csv, "w", newline="", encoding="utf-8") as f:
            w = csv.DictWriter(f, fieldnames=cols)
            w.writeheader()
            w.writerows(rows)


if __name__ == "__main__":
    main()
